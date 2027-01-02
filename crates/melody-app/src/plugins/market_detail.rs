//! 插件市场：分页切片 + 应用内插件详情页。
//!
//! 拆成独立模块的两块职责：
//!
//! - [`paginate_slice`] / [`render_market_pager`]：市场列表按页渲染，避免插件
//!   增多后一次性构建全部卡片（每页 [`MARKET_PAGE_SIZE`] 条）；
//! - [`render_market_detail`]：点开任意市场卡片后的详情视图。顶部是一条可点击
//!   面包屑 `← 插件市场 / 插件名` 作为一级导航（详情态下插件中心不再挂自己的
//!   标题栏，不会出现双层顶栏），其下依次是 Hero（图标 / 标题 / 状态 / 主操作
//!   / 简介 / 标签）与两栏正文（左侧 README 主阅读卡，右侧「权限 + 插件信息」
//!   合并侧栏）。仓库主页收成 Hero 操作区里的一个图标按钮。
//!
//! README 的**网络拉取不在这里**：详情页只消费 [`ReadmeState`]，真正的后台
//! 线程在 `melody_core::plugin::spawn_readme_fetch`，渲染层只做非阻塞取件。
//! 颜色一律走 [`TokenPalette`]，不存在任何硬编码色值。

use std::{borrow::Cow, rc::Rc};

use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::plugin::{MarketplaceEntry, MarketplaceInstallState};
use melody_core::InstallProgress;
use melody_plugin_api::PermissionSpec;

use crate::plugins::icon_asset::{render_plugin_icon, PluginIconSource};
use crate::plugins::install_queue;
use crate::plugins::pages::PermissionKind;
use crate::plugins::renderer::{render_markdown_readonly, render_permission_chip, TokenPalette};
use crate::theme_bridge::{
    CAPTION_FONT_SIZE, SMALL_FONT_SIZE, TITLE_FONT_SIZE, UI_LINE_HEIGHT, WEIGHT_MEDIUM,
    WEIGHT_SEMIBOLD,
};
use crate::ui::RADIUS_SM;

/// Kettu 界面字号（`--ui-size`）。
const UI_FONT_SIZE: f32 = 13.0;
/// Kettu 控件行高（`--text-control--line-height`）。
const CONTROL_LINE_HEIGHT: f32 = 18.0;
/// Kettu 小号行高（`--text-small--line-height`）。
const SMALL_LINE_HEIGHT: f32 = 16.0;
/// Kettu 说明行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;
/// Kettu 页面标题行高（`--line-height-title`）。
const TITLE_LINE_HEIGHT: f32 = TITLE_FONT_SIZE * 1.2;

/// 市场列表每页条目数（默认分页大小）。
pub const MARKET_PAGE_SIZE: usize = 12;

/// README 渲染上限（字符数）：超出部分截断并提示。
///
/// 512 KiB 的 Markdown 每帧完整解析会拖慢渲染线程；详情页只展示前 12 万
/// 字符，足够覆盖正常 README，又不会让滚动掉帧。
const MAX_README_DISPLAY_CHARS: usize = 120_000;

// ---------------------------------------------------------------------------
// 分页切片（纯函数）
// ---------------------------------------------------------------------------

/// 一页切片：归一化后的页码（0 起）、总页数与当页条目。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSlice<'a, T> {
    /// 归一化后的页码（0 起，永远落在 `0..page_count`）。
    pub page: usize,
    /// 总页数（空列表也至少 1 页，界面上不会出现「第 1 / 0 页」）。
    pub page_count: usize,
    /// 当页条目。
    pub items: &'a [T],
}

/// 把任意条目列表切成第 `page` 页（`page_size` 条/页）。
///
/// - `page` 越界时夹到最后一页，调用方不需要自己处理索引边界；
/// - `page_size == 0` 按 1 条/页处理，绝不除零。
pub fn paginate_slice<T>(items: &[T], page: usize, page_size: usize) -> PageSlice<'_, T> {
    let page_size = page_size.max(1);
    let page_count = if items.is_empty() {
        1
    } else {
        items.len().div_ceil(page_size)
    };
    let page = page.min(page_count.saturating_sub(1));
    let start = page * page_size;
    let end = (start + page_size).min(items.len());
    let window = if start < end { &items[start..end] } else { &[] };
    PageSlice {
        page,
        page_count,
        items: window,
    }
}

/// 页码切换回调：`(目标页码, 事件, 窗口, App)`。
type PageHandler = Rc<dyn Fn(usize, &ClickEvent, &mut Window, &mut App)>;

/// 分页器上要展示的页码（`None` 表示省略号）。
///
/// 页数不多（≤ 7）时全部展示；否则固定首末页 + 当前页左右各一页，中间用
/// 省略号收口，避免几十个页码按钮把工具栏撑爆。
fn pager_slots(page: usize, page_count: usize) -> Vec<Option<usize>> {
    if page_count <= 7 {
        return (0..page_count).map(Some).collect();
    }
    let last = page_count - 1;
    let mut slots = vec![Some(0)];
    let start = page.saturating_sub(1).max(1);
    let end = (page + 1).min(last.saturating_sub(1));
    if start > 1 {
        slots.push(None);
    }
    for p in start..=end {
        slots.push(Some(p));
    }
    if end + 1 < last {
        slots.push(None);
    }
    slots.push(Some(last));
    slots
}

/// 分页条：左侧「第 x / y 页 · 共 n 个插件」，右侧页码 + 上一页 / 下一页。
///
/// `on_page` 由插件中心注入（弱实体回调），本模块不持有任何视图状态。
pub fn render_market_pager(
    id_prefix: &str,
    page: usize,
    page_count: usize,
    total_items: usize,
    palette: &TokenPalette,
    on_page: impl Fn(usize, &ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_page: PageHandler = Rc::new(on_page);
    let at_first = page == 0;
    let at_last = page + 1 >= page_count;

    let prev_handler = on_page.clone();
    let prev_button = Button::new(SharedString::from(format!("{id_prefix}-prev")))
        .ghost()
        .small()
        .label("上一页")
        .disabled(at_first)
        .on_click(move |event, window, cx| {
            prev_handler(page.saturating_sub(1), event, window, cx);
        });
    let next_handler = on_page.clone();
    let next_button = Button::new(SharedString::from(format!("{id_prefix}-next")))
        .ghost()
        .small()
        .label("下一页")
        .disabled(at_last)
        .on_click(move |event, window, cx| {
            next_handler(page.saturating_add(1), event, window, cx);
        });

    let number_buttons = pager_slots(page, page_count)
        .into_iter()
        .map(|slot| match slot {
            Some(target) => {
                let handler = on_page.clone();
                let selected = target == page;
                Button::new(SharedString::from(format!("{id_prefix}-page-{target}")))
                    .small()
                    .when(selected, |this| this.primary())
                    .when(!selected, |this| this.ghost())
                    .label(SharedString::from(format!("{}", target + 1)))
                    .on_click(move |event, window, cx| {
                        handler(target, event, window, cx);
                    })
                    .into_any_element()
            }
            None => div()
                .px(px(4.))
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(SMALL_LINE_HEIGHT))
                .text_color(palette.muted)
                .child("…")
                .into_any_element(),
        })
        .collect::<Vec<_>>();

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .pt(px(2.))
        .child(
            div()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(SMALL_LINE_HEIGHT))
                .text_color(palette.muted)
                .child(format!(
                    "第 {} / {} 页 · 共 {} 个插件",
                    page + 1,
                    page_count,
                    total_items
                )),
        )
        .child(
            h_flex()
                .items_center()
                .gap(px(2.))
                .children(number_buttons)
                .child(prev_button)
                .child(next_button),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 详情页数据
// ---------------------------------------------------------------------------

/// README 的加载状态（内存缓存里按插件 id 存一份）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ReadmeState {
    /// 还没有发起拉取（选中详情页的瞬间就会切到 [`Self::Loading`]）。
    #[default]
    Idle,
    /// 后台线程正在拉取。
    Loading,
    /// 拉取成功：原始 Markdown。
    Ready(String),
    /// 没有可用地址 / 拉取失败：参数是中文原因。
    Unavailable(String),
}

/// 详情页操作回传闭包（与 `Button::on_click` 同签名，只是多带一个动作参数）。
type DetailActionHandler = Rc<dyn Fn(MarketDetailAction, &ClickEvent, &mut Window, &mut App)>;

/// 详情页上的操作意图（由插件中心统一解释成安装 / 打开 / 返回等动作）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketDetailAction {
    /// 返回市场列表。
    Back,
    /// 安装或更新（有无更新由当前安装态决定）。
    Install,
    /// 打开插件页面（仅已安装时可点）。
    Open,
    /// 用浏览器打开主页。
    Homepage,
    /// 重新拉取仓库说明。
    RetryReadme,
}

// ---------------------------------------------------------------------------
// 权限清单
// ---------------------------------------------------------------------------

/// 把权限声明拆成 `(文案, 是否高风险)`：写入 / 执行 / 联网高亮。
///
/// 风险判定复用 [`PermissionKind::is_risky`]，与列表卡片的权限徽章是同一套
/// 规则；着色交给 `render_permission_chip`，三处界面不会各画各的。
fn permission_chips(permissions: &PermissionSpec) -> Vec<(String, bool)> {
    use PermissionKind::{
        BackgroundDaemon, Bus, FsRead, FsWrite, Http, Kv, LocalServer, Notifications, OsAutomation,
        ProcessExec, Pty,
    };

    let mut chips: Vec<(String, PermissionKind)> = Vec::new();
    if permissions.fs_read {
        chips.push(("读取授权目录".to_string(), FsRead));
    }
    if permissions.fs_write {
        chips.push(("写入授权目录".to_string(), FsWrite));
    }
    if permissions.process_exec {
        chips.push(("执行命令".to_string(), ProcessExec));
    }
    if permissions.pty {
        chips.push(("交互式终端".to_string(), Pty));
    }
    if permissions.background_daemon {
        chips.push(("后台守护进程".to_string(), BackgroundDaemon));
    }
    if permissions.local_server {
        chips.push(("监听本地端口".to_string(), LocalServer));
    }
    if permissions.os_automation {
        chips.push(("驱动系统自动化".to_string(), OsAutomation));
    }
    for domain in &permissions.http_domains {
        chips.push((format!("联网：{domain}"), Http));
    }
    if permissions.kv {
        chips.push(("键值存储".to_string(), Kv));
    }
    if permissions.notifications {
        chips.push(("发送通知".to_string(), Notifications));
    }
    if permissions.allows_any_bus_target() {
        chips.push(("调用任意插件能力".to_string(), Bus));
    } else if !permissions.bus_invoke.is_empty() {
        chips.push((
            format!("调用 {} 个插件能力", permissions.bus_invoke.len()),
            Bus,
        ));
    }
    chips
        .into_iter()
        .map(|(label, kind)| (label, kind.is_risky()))
        .collect()
}

// ---------------------------------------------------------------------------
// 展示辅助（纯函数）
// ---------------------------------------------------------------------------

/// 版本变化文案（可更新时展示 `旧 → 新`，其余返回 `None`）。
pub fn version_change_label(state: &MarketplaceInstallState) -> Option<String> {
    match state {
        MarketplaceInstallState::UpdateAvailable {
            installed,
            available,
        } => Some(format!("{installed} → {available}")),
        _ => None,
    }
}

/// 分类 key → 中文展示名。
///
/// 索引里的 `category` 是自由字符串，仓库可能写 `knowledge` 也可能写
/// `知识管理`；界面上只把已知的英文 key 翻成中文，未知分类原样保留，
/// 空串归为「未分类」——任何时候都不把英文 key 裸打在卡片上。
pub fn category_label(category: &str) -> Cow<'_, str> {
    let trimmed = category.trim();
    if trimmed.is_empty() {
        return Cow::Borrowed("未分类");
    }
    match trimmed.to_lowercase().as_str() {
        "knowledge" | "notes" | "知识管理" => Cow::Borrowed("知识管理"),
        "productivity" | "效率工具" => Cow::Borrowed("效率工具"),
        "assistant" | "ai" | "ai 助手" => Cow::Borrowed("AI 助手"),
        "developer" | "dev" | "开发者" => Cow::Borrowed("开发者"),
        _ => Cow::Borrowed(trimmed),
    }
}

/// 索引 `updated_at` 的可读形式：`2026-01-01T00:00:00Z` → `2026-01-01 00:00`。
///
/// 只做展示层裁剪（去掉生硬的 `T` / 秒 / `Z` / 时区后缀），不换算时区；
/// 空值归为「未知」，不符合 ISO 形态的字符串原样返回——一个时间戳不该让
/// 底部元信息整块消失。
pub fn format_index_timestamp(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return "未知".to_string();
    }
    let Some((date, rest)) = raw.split_once('T') else {
        return raw.to_string();
    };
    match rest.get(..5) {
        Some(minutes) if minutes.as_bytes().get(2) == Some(&b':') => {
            format!("{date} {minutes}")
        }
        _ => raw.to_string(),
    }
}

// ---------------------------------------------------------------------------
// 详情页
// ---------------------------------------------------------------------------

/// README 截断（按字符边界，不会切坏多字节字符）。
fn clamp_readme(text: &str) -> (&str, bool) {
    match text.char_indices().nth(MAX_README_DISPLAY_CHARS) {
        Some((index, _)) => (&text[..index], true),
        None => (text, false),
    }
}

/// 详情页渲染所需的全部快照（参数多了以后收成一个结构体，读起来更清楚）。
pub struct MarketDetailView<'a> {
    /// 市场条目（索引里的那一份）。
    pub entry: &'a MarketplaceEntry,
    /// 相对本地安装态的对比结果。
    pub state: MarketplaceInstallState,
    /// 是否正在后台安装 / 更新。
    pub installing: bool,
    /// 最近一次安装进度（还没上报时为 `None`，显示「准备中…」）。
    pub install_progress: Option<&'a InstallProgress>,
    /// 最近一次安装 / 更新的回执。
    pub notice: Option<(&'a str, bool)>,
    /// README 的加载状态（来自插件的内存缓存）。
    pub readme: &'a ReadmeState,
}

/// 详情页主操作区：两个动作彼此独立，互不遮蔽。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetailActions {
    /// 是否显示「打开」按钮（只要本地装过就能打开）。
    pub can_open: bool,
    /// 「安装 / 更新」按钮的文案；`None` 表示不显示该按钮。
    pub install_label: Option<&'static str>,
}

/// 按安装态算出详情页的两个主操作。
///
/// 「打开」与「安装 / 更新」拆开：`UpdateAvailable` 时既要能立刻更新，也要能
/// 先打开当前已装的旧版本，不能让前者把后者挤掉。
pub fn detail_actions(
    state: &MarketplaceInstallState,
    has_archive: bool,
    installing: bool,
) -> DetailActions {
    let update = matches!(state, MarketplaceInstallState::UpdateAvailable { .. });
    // 已是最新 / 索引里没有安装包时都不需要安装按钮。
    let installable = has_archive && !matches!(state, MarketplaceInstallState::Installed);
    let install_label = if !installable {
        None
    } else if installing {
        Some(if update {
            "更新中…"
        } else {
            "安装中…"
        })
    } else {
        Some(if update { "更新" } else { "安装" })
    };
    DetailActions {
        can_open: !matches!(state, MarketplaceInstallState::NotInstalled),
        install_label,
    }
}

/// 主页按钮的图标：`github.com` 用品牌图标，其余一律通用外链图标。
///
/// 只做 host 级宽松匹配（大小写不敏感、允许 `www.` 前缀、协议头可省略）：
/// 认不出来的地址仍要能点开，一个图标不该让按钮消失。
fn homepage_icon(homepage: &str) -> gpui_kit::assets::IconName {
    let trimmed = homepage.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if host == "github.com" {
        gpui_kit::assets::IconName::Github
    } else {
        gpui_kit::assets::IconName::ExternalLink
    }
}

/// 渲染应用内插件详情页。
///
/// `on_action` 统一回传 [`MarketDetailAction`]，把「返回 / 安装 / 打开 /
/// 浏览器打开 / 重试 README」全部交给插件中心处理，本模块不直接触碰网络与
/// 插件运行时。
pub fn render_market_detail(
    view: MarketDetailView<'_>,
    palette: &TokenPalette,
    on_action: impl Fn(MarketDetailAction, &ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let MarketDetailView {
        entry,
        state,
        installing,
        install_progress,
        notice,
        readme,
    } = view;
    let state = &state;
    let on_action: DetailActionHandler = Rc::new(on_action);

    let state_color = match state {
        MarketplaceInstallState::NotInstalled => palette.muted,
        MarketplaceInstallState::Installed => palette.success,
        MarketplaceInstallState::UpdateAvailable { .. } => palette.primary,
    };
    let version_change = version_change_label(state);
    let has_archive = !entry.download_url.trim().is_empty();
    let actions = detail_actions(state, has_archive, installing);

    // ---- 一级导航：一条可点击面包屑 --------------------------------------
    // 详情页自带这条导航栏（插件中心在详情态不再挂自己的标题栏），因此必须
    // 有回到列表的入口。独立的「返回」按钮和静态的「插件市场」文案是同一个
    // 入口画了两遍，这里收成 `← 插件市场 / 插件名`：前半截可点（`plugin-detail-back`
    // 这个 id 保持不变），后半截是当前页、不可点。
    let back = on_action.clone();
    let breadcrumb = h_flex()
        .items_center()
        .gap(px(6.))
        .child(
            h_flex()
                .id("plugin-detail-back")
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.muted)
                .hover(|style| style.text_color(palette.foreground))
                .child("←")
                .child("插件市场")
                .on_click(move |event, window, cx| {
                    back(MarketDetailAction::Back, event, window, cx);
                }),
        )
        .child(
            div()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.border)
                .child("/"),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(UI_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(palette.foreground)
                .child(entry.name.clone()),
        );

    // 主页入口收成 Hero 里的一个图标按钮：导航栏只留面包屑，不再在右侧挂
    // 一条长文案按钮。
    let homepage_button: Option<AnyElement> = if entry.homepage.trim().is_empty() {
        None
    } else {
        let homepage = on_action.clone();
        Some(
            Button::new(SharedString::from(format!(
                "plugin-detail-home-{}",
                entry.id
            )))
            .ghost()
            .small()
            .icon(Icon::new(homepage_icon(entry.homepage.trim())).size_4())
            .tooltip("打开仓库主页")
            .on_click(move |event, window, cx| {
                homepage(MarketDetailAction::Homepage, event, window, cx);
            })
            .into_any_element(),
        )
    };

    let nav = h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(8.))
        .child(breadcrumb);

    // ---- 主操作（安装 / 更新 + 打开） -----------------------------------
    // 「打开」与「安装 / 更新」是两个独立动作：有新版本时既能立即更新，也能
    // 先打开当前已装的旧版本，不再互相遮蔽。
    let install_button: Option<AnyElement> = actions.install_label.map(|label| {
        let install = on_action.clone();
        Button::new(SharedString::from(format!(
            "plugin-detail-install-{}",
            entry.id
        )))
        .primary()
        .small()
        .label(label)
        .disabled(installing)
        .on_click(move |event, window, cx| {
            install(MarketDetailAction::Install, event, window, cx);
        })
        .into_any_element()
    });
    let open_button: Option<AnyElement> = if actions.can_open {
        let open = on_action.clone();
        // 「打开」永远是次要动作：即使它是 Hero 里唯一的按钮也用 outline，
        // 一块刺眼的反色实心按钮会把详情页的视觉重心拽到角落去。
        Some(
            Button::new(SharedString::from(format!(
                "plugin-detail-open-{}",
                entry.id
            )))
            .outline()
            .small()
            .label("打开")
            .on_click(move |event, window, cx| {
                open(MarketDetailAction::Open, event, window, cx);
            })
            .into_any_element(),
        )
    } else {
        None
    };

    // ---- Hero：图标底托 + 标题行 + 右侧单行主操作 ------------------------
    let mut hero = v_flex()
        .w_full()
        .gap(px(10.))
        .p(px(20.))
        .rounded(px(12.))
        .bg(palette.surface)
        .border_1()
        .border_color(palette.border)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            // 对齐 Kettu `features/marketplace/redesign.css:1320-1329` `.mx-icon-tile`：
                            // 无描边 `--bg-subtle` 底托 + `--muted` 图标。
                            div()
                                .flex_shrink_0()
                                .size(px(52.))
                                .rounded(px(14.))
                                .bg(palette.muted.alpha(0.28))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(render_plugin_icon(
                                    &PluginIconSource::for_marketplace(entry),
                                    px(26.),
                                    palette.muted,
                                )),
                        )
                        .child(
                            v_flex()
                                .min_w_0()
                                .gap(px(3.))
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(TITLE_FONT_SIZE))
                                                .line_height(px(TITLE_LINE_HEIGHT))
                                                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                                                .text_color(palette.foreground)
                                                .child(entry.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(SMALL_FONT_SIZE))
                                                .line_height(px(SMALL_LINE_HEIGHT))
                                                .text_color(palette.muted)
                                                .child(format!("v{}", entry.version)),
                                        )
                                        // 对齐 Kettu `plugin-state.css` `.k-plug-state`：6px 圆点 + 纯文字。
                                        .child(
                                            h_flex()
                                                .flex_shrink_0()
                                                .items_center()
                                                .gap(px(5.))
                                                .text_size(px(CAPTION_FONT_SIZE))
                                                .line_height(px(CAPTION_LINE_HEIGHT))
                                                .font_weight(FontWeight(WEIGHT_MEDIUM))
                                                .text_color(state_color)
                                                .child(
                                                    div()
                                                        .size(px(6.))
                                                        .flex_shrink_0()
                                                        .rounded_full()
                                                        .bg(state_color),
                                                )
                                                .child(state.label()),
                                        )
                                        .when_some(version_change, |this, change| {
                                            this.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(CAPTION_FONT_SIZE))
                                                    .line_height(px(CAPTION_LINE_HEIGHT))
                                                    .text_color(palette.primary)
                                                    .child(change),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(SMALL_FONT_SIZE))
                                        .line_height(px(SMALL_LINE_HEIGHT))
                                        .text_color(palette.muted)
                                        .child(format!(
                                            "{} · {}",
                                            if entry.author.is_empty() {
                                                "未知作者"
                                            } else {
                                                entry.author.as_str()
                                            },
                                            category_label(&entry.category),
                                        )),
                                ),
                        ),
                )
                .child(
                    // 主操作单行水平并排：安装 / 更新、打开，最后一个图标按钮
                    // 是仓库主页（github.com 用品牌图标，其余用外链图标）。
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(8.))
                        .when_some(install_button, |this, button| this.child(button))
                        .when_some(open_button, |this, button| this.child(button))
                        .when_some(homepage_button, |this, button| this.child(button)),
                ),
        );

    if !entry.description.is_empty() {
        hero = hero.child(
            div()
                .w_full()
                .text_size(px(UI_FONT_SIZE))
                .line_height(relative(UI_LINE_HEIGHT))
                .text_color(palette.muted)
                .child(entry.description.clone()),
        );
    }

    if !entry.tags.is_empty() {
        hero = hero.child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .children(entry.tags.iter().map(|tag| {
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(RADIUS_SM))
                        .bg(palette.foreground.alpha(0.055))
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(palette.muted)
                        .child(tag.clone())
                })),
        );
    }

    // 安装确认：只要存在待安装动作、且插件声明了高危权限，就在主操作下方
    // 明确提示一次。详情页的权限胶囊会逐条列出，这一行负责让人在按「安装」
    // 之前先停一秒（与列表卡片的权限徽章共用同一套风险判定）。
    let risky_permissions = permission_chips(&entry.permissions)
        .into_iter()
        .filter(|(_, risky)| *risky)
        .count();
    if risky_permissions > 0 && actions.install_label.is_some() && !installing {
        hero = hero.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(6.))
                .child(
                    Icon::new(gpui_kit::assets::IconName::TriangleAlert)
                        .with_size(px(13.))
                        .text_color(palette.danger),
                )
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(CONTROL_LINE_HEIGHT))
                        .text_color(palette.danger)
                        .child(format!(
                            "该插件声明了 {risky_permissions} 项高危权限，安装前请确认来源可信。"
                        )),
                ),
        );
    }

    // 运行档位信任提示：安装前必须让用户看清「沙箱拦截」还是「原生可信进程」。
    hero = hero.child(crate::plugins::renderer::render_runtime_tier_notice(
        entry.runtime_tier,
        palette,
    ));

    // 安装 / 更新进行中：这里只留一行阶段文案。进度条只在顶部队列里出现一次，
    // 详情页再画一根就是同一份进度画两遍。
    if installing {
        hero = hero.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(6.))
                .child(
                    Icon::new(gpui_kit::assets::IconName::LoaderCircle)
                        .with_size(px(13.))
                        .text_color(palette.primary),
                )
                .child(
                    div()
                        .text_size(px(SMALL_FONT_SIZE))
                        .line_height(px(CONTROL_LINE_HEIGHT))
                        .text_color(palette.primary)
                        .child(format!(
                            "{} · {}",
                            if matches!(state, MarketplaceInstallState::UpdateAvailable { .. }) {
                                "更新中"
                            } else {
                                "安装中"
                            },
                            install_queue::install_phase_label(install_progress),
                        )),
                )
                .child(
                    div()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(palette.muted)
                        .child("完整进度见顶部队列"),
                ),
        );
    }

    if let Some((message, is_error)) = notice {
        hero = hero.child(
            div()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(if is_error {
                    palette.danger
                } else {
                    palette.success
                })
                .child(message.to_string()),
        );
    }

    // 既没装过、索引里也没有安装包：没有任何主操作可点，给一句说明兜底。
    if !actions.can_open && actions.install_label.is_none() {
        hero = hero.child(
            div()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.muted)
                .child("索引暂未提供安装包，暂时只能通过仓库主页了解该插件。"),
        );
    }

    // ---- 合并侧栏·上半：权限 ---------------------------------------------
    let chips = permission_chips(&entry.permissions);
    let sidecar = entry.runtime_tier == melody_plugin_api::RuntimeTier::Sidecar;
    let mut permissions_section = v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(UI_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .text_color(palette.foreground)
                .child(if sidecar {
                    "能力声明（原生进程）"
                } else {
                    "权限"
                }),
        )
        .when(sidecar, |this| {
            this.child(
                div()
                    .text_size(px(CAPTION_FONT_SIZE))
                    .line_height(px(CAPTION_LINE_HEIGHT))
                    .text_color(palette.warning)
                    .child("以下声明由原生进程自行执行，宿主不提供沙箱拦截。"),
            )
        });
    if chips.is_empty() {
        permissions_section = permissions_section.child(
            div()
                .text_size(px(SMALL_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .text_color(palette.muted)
                .child("未声明任何权限（最小权限运行）"),
        );
    } else {
        permissions_section = permissions_section.child(
            h_flex().w_full().flex_wrap().gap(px(4.)).children(
                chips
                    .into_iter()
                    .map(|(label, risky)| render_permission_chip(label, risky, palette)),
            ),
        );
    }

    // ---- 仓库说明（README） ---------------------------------------------
    let retry_readme = on_action.clone();
    let retry_button = Button::new("plugin-detail-readme-retry")
        .ghost()
        .small()
        .label("重试")
        .on_click(move |event, window, cx| {
            retry_readme(MarketDetailAction::RetryReadme, event, window, cx);
        });

    let readme_body: AnyElement = match readme {
        ReadmeState::Idle | ReadmeState::Loading => h_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .py(px(12.))
            .child(
                Icon::new(gpui_kit::assets::IconName::LoaderCircle)
                    .with_size(px(14.))
                    .text_color(palette.muted),
            )
            .child(
                div()
                    .text_size(px(UI_FONT_SIZE))
                    .line_height(px(CONTROL_LINE_HEIGHT))
                    .text_color(palette.muted)
                    .child("正在从仓库加载说明…"),
            )
            .into_any_element(),
        ReadmeState::Ready(text) => {
            let (body, truncated) = clamp_readme(text);
            v_flex()
                .w_full()
                .gap(px(6.))
                .child(render_markdown_readonly(body, palette))
                .when(truncated, |this| {
                    this.child(
                        div()
                            .text_size(px(CAPTION_FONT_SIZE))
                            .line_height(px(CAPTION_LINE_HEIGHT))
                            .text_color(palette.muted)
                            .child(format!(
                                "说明超过 {} 字符，仅展示前面部分。",
                                MAX_README_DISPLAY_CHARS
                            )),
                    )
                })
                .into_any_element()
        }
        ReadmeState::Unavailable(reason) => v_flex()
            .w_full()
            .gap(px(8.))
            .py(px(10.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Icon::new(gpui_kit::assets::IconName::FileText)
                            .with_size(px(14.))
                            .text_color(palette.muted),
                    )
                    .child(
                        div()
                            .text_size(px(UI_FONT_SIZE))
                            .line_height(px(CONTROL_LINE_HEIGHT))
                            .text_color(palette.foreground)
                            .child("暂时无法显示仓库说明"),
                    ),
            )
            .child(
                div()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(CONTROL_LINE_HEIGHT))
                    .text_color(palette.muted)
                    .child(reason.clone()),
            )
            .child(h_flex().items_center().gap(px(4.)).child(retry_button))
            .into_any_element(),
    };

    // 正文左侧的主阅读卡：Markdown 直接落进卡片，不再叠一层「仓库说明」标题行
    // （README 自己的一级标题会紧挨着它，看起来像两个标题摞在一起）。
    let readme_card = v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(8.))
        .p(px(20.))
        .rounded(px(12.))
        .bg(palette.surface)
        .border_1()
        .border_color(palette.border)
        .child(readme_body);

    // ---- 合并侧栏·下半：插件信息 -----------------------------------------
    // 窄侧栏里「标签 / 值」左右对齐：值过长时折行，不把标签挤成竖排。
    let info_row = |label: &'static str, value: String| {
        h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(SMALL_LINE_HEIGHT))
                    .text_color(palette.muted)
                    .child(label),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(SMALL_FONT_SIZE))
                    .line_height(px(SMALL_LINE_HEIGHT))
                    .text_color(palette.foreground)
                    .child(value),
            )
    };
    let mut info_section = v_flex()
        .w_full()
        .gap(px(6.))
        .pt(px(12.))
        .border_t_1()
        .border_color(palette.border)
        .child(
            div()
                .text_size(px(UI_FONT_SIZE))
                .line_height(px(CONTROL_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                .text_color(palette.foreground)
                .child("插件信息"),
        )
        .child(info_row("标识", entry.id.clone()))
        .child(info_row("版本", format!("v{}", entry.version)))
        .child(info_row(
            "作者",
            if entry.author.is_empty() {
                "未知作者".to_string()
            } else {
                entry.author.clone()
            },
        ))
        .child(info_row(
            "分类",
            category_label(&entry.category).into_owned(),
        ));
    if !entry.min_host_version.trim().is_empty() {
        info_section = info_section.child(info_row(
            "最低宿主版本",
            entry.min_host_version.trim().to_string(),
        ));
    }

    // ---- 右侧单张侧栏卡：权限 + 插件信息 ---------------------------------
    let side_card = v_flex()
        .w(px(260.))
        .flex_shrink_0()
        .gap(px(12.))
        .p(px(16.))
        .rounded(px(12.))
        .bg(palette.surface)
        .border_1()
        .border_color(palette.border)
        .child(permissions_section)
        .child(info_section);

    // ---- 正文两栏：README 主阅读卡 + 合并侧栏 ----------------------------
    let body_columns = h_flex()
        .w_full()
        .items_start()
        .gap(px(12.))
        .child(readme_card)
        .child(side_card);

    v_flex()
        .w_full()
        .gap(px(12.))
        .child(nav)
        .child(hero)
        .child(body_columns)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        category_label, clamp_readme, detail_actions, format_index_timestamp, homepage_icon,
        pager_slots, paginate_slice, permission_chips, DetailActions, MARKET_PAGE_SIZE,
    };
    use gpui_kit::assets::IconName;
    use melody_core::plugin::MarketplaceInstallState;
    use melody_plugin_api::PermissionSpec;

    fn items(count: usize) -> Vec<usize> {
        (0..count).collect()
    }

    #[test]
    fn paginate_slice_walks_pages_and_clamps_bounds() {
        let all = items(25);
        let first = paginate_slice(&all, 0, MARKET_PAGE_SIZE);
        assert_eq!(first.page, 0);
        assert_eq!(first.page_count, 3);
        assert_eq!(first.items, &all[0..12]);

        let second = paginate_slice(&all, 1, MARKET_PAGE_SIZE);
        assert_eq!(second.items, &all[12..24]);

        let last = paginate_slice(&all, 2, MARKET_PAGE_SIZE);
        assert_eq!(last.items, &all[24..25]);

        // 越界页码夹到最后一页，调用方不需要自己算边界。
        let clamped = paginate_slice(&all, 99, MARKET_PAGE_SIZE);
        assert_eq!(clamped.page, 2);
        assert_eq!(clamped.items, &all[24..25]);

        // 空列表也是 1 页、0 条，界面不会出现「第 1 / 0 页」。
        let empty: Vec<usize> = Vec::new();
        let page = paginate_slice(&empty, 3, MARKET_PAGE_SIZE);
        assert_eq!(page.page, 0);
        assert_eq!(page.page_count, 1);
        assert!(page.items.is_empty());

        // page_size = 0 按 1 条/页处理，绝不除零 / panic。
        let page = paginate_slice(&all, 0, 0);
        assert_eq!(page.page_count, all.len());
        assert_eq!(page.items, &all[0..1]);

        // 正好整除时不多出空页。
        let exact_items = items(24);
        let exact = paginate_slice(&exact_items, 1, MARKET_PAGE_SIZE);
        assert_eq!(exact.page_count, 2);
        assert_eq!(exact.items.len(), 12);
    }

    #[test]
    fn pager_slots_collapse_long_page_lists() {
        assert_eq!(pager_slots(0, 1), vec![Some(0)]);
        assert_eq!(
            pager_slots(2, 5),
            vec![Some(0), Some(1), Some(2), Some(3), Some(4)]
        );
        // 第一页：首页 + 第二页 + 省略号 + 末页。
        assert_eq!(pager_slots(0, 10), vec![Some(0), Some(1), None, Some(9)]);
        // 中间页：首页 + 省略号 + 左右各一页 + 省略号 + 末页。
        assert_eq!(
            pager_slots(5, 10),
            vec![Some(0), None, Some(4), Some(5), Some(6), None, Some(9)]
        );
        // 倒数第二页与末页：省略号收口，始终保留末页。
        assert_eq!(
            pager_slots(8, 10),
            vec![Some(0), None, Some(7), Some(8), Some(9)]
        );
        assert_eq!(pager_slots(9, 10), vec![Some(0), None, Some(8), Some(9)]);

        // 任意页数 / 页码组合：真实页码都在范围内、包含当前页且不重复。
        for page_count in 1..=40 {
            for page in 0..page_count {
                let slots = pager_slots(page, page_count);
                let pages: Vec<usize> = slots.iter().flatten().copied().collect();
                assert!(pages.iter().all(|p| *p < page_count));
                assert!(pages.contains(&page), "{page}/{page_count} 丢了当前页");
                let mut deduped = pages.clone();
                deduped.dedup();
                assert_eq!(deduped, pages, "{page}/{page_count} 出现重复页码");
            }
        }
    }

    #[test]
    fn detail_actions_split_open_and_update() {
        let update = MarketplaceInstallState::UpdateAvailable {
            installed: "0.9.0".to_string(),
            available: "1.0.0".to_string(),
        };

        // 有新版本：主操作是「更新」，同时仍然给「打开」，两者不互相遮蔽。
        assert_eq!(
            detail_actions(&update, true, false),
            DetailActions {
                can_open: true,
                install_label: Some("更新"),
            }
        );

        // 正在更新：按钮文案切到进度态，但「打开」还在。
        assert_eq!(
            detail_actions(&update, true, true),
            DetailActions {
                can_open: true,
                install_label: Some("更新中…"),
            }
        );

        // 已是最新：只有「打开」，没有安装 / 更新。
        assert_eq!(
            detail_actions(&MarketplaceInstallState::Installed, true, false),
            DetailActions {
                can_open: true,
                install_label: None,
            }
        );

        // 没装过：只有「安装」，还没有可打开的东西。
        assert_eq!(
            detail_actions(&MarketplaceInstallState::NotInstalled, true, false),
            DetailActions {
                can_open: false,
                install_label: Some("安装"),
            }
        );
        assert_eq!(
            detail_actions(&MarketplaceInstallState::NotInstalled, true, true),
            DetailActions {
                can_open: false,
                install_label: Some("安装中…"),
            }
        );

        // 索引里没有安装包：装不了，但装过的仍能打开。
        assert_eq!(
            detail_actions(&MarketplaceInstallState::NotInstalled, false, false),
            DetailActions {
                can_open: false,
                install_label: None,
            }
        );
        assert_eq!(
            detail_actions(&update, false, false),
            DetailActions {
                can_open: true,
                install_label: None,
            }
        );
    }

    #[test]
    fn detail_view_renders_open_and_install_as_two_buttons() {
        // 回归守卫：两个按钮必须是各自独立的元素，不能再挤在同一个
        // 「主操作」槽位里（`UpdateAvailable` 时「打开」曾把「更新」挤掉）。
        let production = include_str!("market_detail.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let render = production
            .split("pub fn render_market_detail")
            .nth(1)
            .unwrap_or_default();
        assert!(!render.is_empty(), "详情页渲染函数必须存在");
        assert!(render.contains("plugin-detail-install-"));
        assert!(render.contains("plugin-detail-open-"));
        assert!(!render.contains("primary_action"));
    }

    #[test]
    fn permission_chips_highlight_write_exec_and_network() {
        let permissions = PermissionSpec {
            fs_read: true,
            fs_write: true,
            http_domains: vec!["api.example.com".to_string()],
            kv: true,
            notifications: true,
            process_exec: true,
            bus_invoke: vec!["*".to_string()],
            pty: false,
            background_daemon: false,
            local_server: false,
            os_automation: false,
        };
        let chips = permission_chips(&permissions);
        assert_eq!(
            chips,
            vec![
                ("读取授权目录".to_string(), false),
                ("写入授权目录".to_string(), true),
                ("执行命令".to_string(), true),
                ("联网：api.example.com".to_string(), true),
                ("键值存储".to_string(), false),
                ("发送通知".to_string(), false),
                ("调用任意插件能力".to_string(), false),
            ]
        );

        // 默认权限全拒绝：没有任何徽章。
        assert!(permission_chips(&PermissionSpec::default()).is_empty());

        // 定向能力调用只报数量，不算高风险。
        let scoped = PermissionSpec {
            bus_invoke: vec!["melody.notes::notes.search".to_string()],
            ..PermissionSpec::default()
        };
        assert_eq!(
            permission_chips(&scoped),
            vec![("调用 1 个插件能力".to_string(), false)]
        );
    }

    #[test]
    fn readme_clamp_keeps_char_boundaries() {
        let short = "# 标题\n正文";
        assert_eq!(clamp_readme(short), (short, false));

        let long = "中".repeat(super::MAX_README_DISPLAY_CHARS + 10);
        let (clamped, truncated) = clamp_readme(&long);
        assert!(truncated);
        assert_eq!(clamped.chars().count(), super::MAX_README_DISPLAY_CHARS);
        assert!(long.starts_with(clamped));
        // 截断点必须落在字符边界上（不会切出半个 UTF-8 字符）。
        assert_eq!(clamped.len(), clamped.chars().count() * "中".len());
    }

    #[test]
    fn category_labels_translate_known_keys_to_chinese() {
        assert_eq!(category_label("knowledge"), "知识管理");
        assert_eq!(category_label("notes"), "知识管理");
        assert_eq!(category_label("productivity"), "效率工具");
        assert_eq!(category_label("assistant"), "AI 助手");
        assert_eq!(category_label("developer"), "开发者");
        // 大小写 / 两侧空白不影响映射。
        assert_eq!(category_label("  Knowledge "), "知识管理");
        // 已经是中文的原样返回，不重复翻译。
        assert_eq!(category_label("知识管理"), "知识管理");
        // 空串归为「未分类」，未知分类原样展示（不丢信息、不裸英文化）。
        assert_eq!(category_label(""), "未分类");
        assert_eq!(category_label("   "), "未分类");
        assert_eq!(category_label("graphics"), "graphics");
    }

    #[test]
    fn index_timestamps_lose_their_iso_noise() {
        assert_eq!(
            format_index_timestamp("2026-01-01T00:00:00Z"),
            "2026-01-01 00:00"
        );
        assert_eq!(
            format_index_timestamp("2026-01-01T08:30:00+08:00"),
            "2026-01-01 08:30"
        );
        assert_eq!(
            format_index_timestamp("2026-01-01T08:30:59.123Z"),
            "2026-01-01 08:30"
        );
        // 只有日期 / 空值 / 无法解析的形式：不 panic、不吞掉原信息。
        assert_eq!(format_index_timestamp("2026-01-01"), "2026-01-01");
        assert_eq!(format_index_timestamp(""), "未知");
        assert_eq!(format_index_timestamp("   "), "未知");
        assert_eq!(format_index_timestamp("昨天"), "昨天");
        assert_eq!(format_index_timestamp("2026-01-01T"), "2026-01-01T");
    }

    #[test]
    fn homepage_button_picks_the_github_mark_only_for_github_hosts() {
        // github.com 用品牌图标；大小写、`www.` 前缀、省略协议头都要认得出来。
        for homepage in [
            "https://github.com/melody/notes",
            "https://www.github.com/melody/notes",
            "HTTPS://WWW.GitHub.com/melody/notes",
            "github.com/melody/notes",
            "  https://GitHub.com  ",
        ] {
            assert_eq!(homepage_icon(homepage), IconName::Github, "{homepage}");
        }
        // 其余地址（含把 github.com 当子串的仿冒域名）一律退回通用外链图标。
        for homepage in [
            "https://gitlab.com/melody/notes",
            "https://github.com.evil.example/melody/notes",
            "https://notgithub.com/melody/notes",
            "",
        ] {
            assert_eq!(
                homepage_icon(homepage),
                IconName::ExternalLink,
                "{homepage}"
            );
        }
    }

    #[test]
    fn detail_page_keeps_one_progress_surface_and_one_nav_bar() {
        // 回归守卫：详情页曾经同时画「队列进度条 + 页内进度条」两根条，返回
        // 按钮又单独占一行，和插件中心的标题栏叠成双层顶栏。
        let production = include_str!("market_detail.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default();
        let render = production
            .split("pub fn render_market_detail")
            .nth(1)
            .unwrap_or_default();
        assert!(!render.is_empty(), "详情页渲染函数必须存在");
        assert!(!render.contains("install_progress_bar"));
        assert!(!render.contains("render_compact_install_progress"));

        // 一级导航只有一条可点击面包屑（不再有独立的 back_row / 独立返回按钮）。
        assert!(render.contains("let breadcrumb"));
        assert!(render.contains("plugin-detail-back"));
        assert!(render.contains("\"插件市场\""));
        assert!(!render.contains("back_row"));

        // 「返回」与「插件市场」不再各画一个元素，导航右侧也不再挂长文字按钮：
        // 主页入口收成 Hero 里的图标按钮。
        assert!(!render.contains("← 返回市场"));
        assert!(!render.contains("浏览器打开主页"));
        assert!(render.contains("plugin-detail-home-"));
        assert!(render.contains("打开仓库主页"));

        // README 不再叠一层「仓库说明」标题：Markdown 直接落进阅读卡。
        assert!(!render.contains("child(\"仓库说明\")"));
        assert!(render.contains("render_markdown_readonly"));

        // 右侧只有一张 260px 侧栏卡，权限与插件信息同卡分节。
        assert!(render.contains(".w(px(260.))"));
        assert!(render.contains("permissions_section"));
        assert!(render.contains("info_section"));
        // 「安装包：索引已提供」这类噪音行不再出现在详情页。
        assert!(!render.contains("\"安装包\""));
    }
}
