//! Kettu 工作台导航对应的原生页面：总览 / 产物 / 定时任务 / 用量 / Bot。
//!
//! 这里只呈现宿主真实持有的配置与工作台状态；没有数据源的能力给出明确的
//! 中文空状态与回到工作台的入口，不塞假统计或伪造的用量数字。

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::motion::{animated_enter, transition_id};
use crate::shell::ClickHandler;
use crate::theme_bridge::ShellPalette;

/// 总览页的真实数据快照（由 `ShellView` 从 `AppState` 组装）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverviewData {
    /// 已启用插件数。
    pub enabled_plugins: usize,
    /// Agent 目录条目数。
    pub agents: usize,
    /// 上次选中的工作区 id（`None` 表示还没有工作区）。
    pub workspace: Option<String>,
    /// 上次选中的会话 id（`None` 表示当前没有活跃会话）。
    pub session: Option<String>,
}

/// 用量页的真实数据快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageData {
    /// 已启用插件数。
    pub enabled_plugins: usize,
    /// Agent 目录条目数。
    pub agents: usize,
    /// 当前侧栏宽度（逻辑像素）。
    pub sidebar_width: u32,
    /// 当前外观模式文案。
    pub theme: String,
    /// 是否开启减弱动态效果。
    pub reduce_motion: bool,
}

/// Bot 页的删除回调（额外携带 Bot 名称）。
pub type BotRemoveHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App, String)>;

/// Bot 页所需的交互回调。
pub struct BotPageActions {
    /// 新增 Bot。
    pub on_add: ClickHandler,
    /// 删除指定 Bot。
    pub on_remove: BotRemoveHandler,
    /// 返回工作台。
    pub on_workbench: ClickHandler,
}

/// 各页面共用的底部入口。
pub struct PageActions {
    /// 新建会话。
    pub on_new_session: ClickHandler,
    /// 返回工作台。
    pub on_workbench: ClickHandler,
}

/// 页面骨架：标题 + 副标题 + 可选右侧徽标 + 可滚动正文。
#[allow(clippy::too_many_arguments)]
fn page_frame(
    key: &'static str,
    title: &str,
    subtitle: &str,
    badge: Option<String>,
    palette: &ShellPalette,
    selection: Hsla,
    motion_enabled: bool,
    body: AnyElement,
) -> AnyElement {
    let content = v_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "kettu-page-{key}"
        ))))
        .size_full()
        .overflow_y_scroll()
        .px(px(28.))
        .py(px(24.))
        .gap(px(20.))
        .child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(22.))
                                .font_semibold()
                                .child(title.to_string()),
                        )
                        .when_some(badge, |this, badge| {
                            this.child(
                                div()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(selection.alpha(0.8))
                                    .text_xs()
                                    .child(badge),
                            )
                        }),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.muted_text)
                        .child(subtitle.to_string()),
                ),
        )
        .child(body);

    animated_enter(
        transition_id("kettu-page", key, 0),
        motion_enabled,
        content.into_any_element(),
    )
}

/// 带真实数据的概览卡片。
fn stat_card(
    title: &str,
    value: &str,
    hint: &str,
    palette: &ShellPalette,
    selection: Hsla,
) -> AnyElement {
    v_flex()
        .flex_1()
        .min_w(px(150.))
        .gap(px(6.))
        .p(px(14.))
        .rounded(px(10.))
        .bg(selection.alpha(0.55))
        .border_1()
        .border_color(palette.muted_text.alpha(0.14))
        .child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(20.))
                .font_semibold()
                .child(value.to_string()),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.muted_text)
                .child(hint.to_string()),
        )
        .into_any_element()
}

/// 空状态里的可选主操作（例如 Bot 页的「新增 Bot」）。
struct EmptyPrimaryAction {
    label: &'static str,
    icon: IconName,
    on_click: ClickHandler,
}

/// 统一空状态：图标 + 标题 + 说明 + 可选主操作 + 返回工作台。
fn empty_state(
    icon: IconName,
    title: &str,
    body: &str,
    primary: Option<EmptyPrimaryAction>,
    on_workbench: ClickHandler,
    palette: &ShellPalette,
) -> AnyElement {
    v_flex()
        .w_full()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(Icon::new(icon).size_8().text_color(palette.muted_text))
        .child(div().text_sm().font_semibold().child(title.to_string()))
        .child(
            div()
                .text_sm()
                .text_color(palette.muted_text)
                .text_center()
                .max_w(px(360.))
                .child(body.to_string()),
        )
        .when_some(primary, |this, action| {
            let on_click = action.on_click;
            this.child(
                Button::new("kettu-page-primary-action")
                    .primary()
                    .small()
                    .label(action.label)
                    .icon(Icon::new(action.icon).size_4())
                    .on_click(move |event, window, cx| on_click(event, window, cx)),
            )
        })
        .child(
            Button::new("kettu-page-open-workbench")
                .ghost()
                .small()
                .label("打开工作台")
                .icon(Icon::new(IconName::ArrowUpRight).size_4())
                .on_click(move |event, window, cx| on_workbench(event, window, cx)),
        )
        .into_any_element()
}

/// 总览页（总览）：把宿主真实持有的工作台与扩展状态汇成一屏。
#[derive(IntoElement)]
pub struct OverviewPage {
    pub data: OverviewData,
    pub actions: PageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for OverviewPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let cards = v_flex()
            .w_full()
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(stat_card(
                        "工作区",
                        self.data.workspace.as_deref().unwrap_or("未选择"),
                        "当前上下文目录",
                        &palette,
                        selection,
                    ))
                    .child(stat_card(
                        "活跃会话",
                        self.data.session.as_deref().unwrap_or("无"),
                        "工作台 SQLite 中记录的会话",
                        &palette,
                        selection,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(stat_card(
                        "已启用插件",
                        &self.data.enabled_plugins.to_string(),
                        "来自插件中心",
                        &palette,
                        selection,
                    ))
                    .child(stat_card(
                        "可用 Agent",
                        &self.data.agents.to_string(),
                        "内置与自定义 ACP Agent",
                        &palette,
                        selection,
                    )),
            );
        let new_session = self.actions.on_new_session.clone();
        let workbench = self.actions.on_workbench.clone();
        let actions = h_flex()
            .w_full()
            .gap(px(8.))
            .child(
                Button::new("kettu-overview-new-session")
                    .primary()
                    .small()
                    .label("新建会话")
                    .icon(Icon::new(IconName::SquarePen).size_4())
                    .on_click(move |event, window, cx| new_session(event, window, cx)),
            )
            .child(
                Button::new("kettu-overview-workbench")
                    .ghost()
                    .small()
                    .label("进入工作台")
                    .icon(Icon::new(IconName::FolderGit2).size_4())
                    .on_click(move |event, window, cx| workbench(event, window, cx)),
            );
        page_frame(
            "overview",
            "总览",
            "本机工作台与扩展的运行状态",
            None,
            &palette,
            selection,
            self.motion_enabled,
            v_flex()
                .w_full()
                .gap(px(18.))
                .child(cards)
                .child(actions)
                .into_any_element(),
        )
    }
}

/// 产物页：当前宿主没有独立的产物索引，给出明确空状态。
#[derive(IntoElement)]
pub struct ArtifactsPage {
    pub actions: PageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for ArtifactsPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selection = cx.theme().sidebar_accent;
        page_frame(
            "artifacts",
            "产物",
            "会话生成的文件与交付物",
            None,
            &self.palette,
            selection,
            self.motion_enabled,
            empty_state(
                IconName::Files,
                "还没有产物",
                "会话中生成的文件与交付物会汇总在这里。先在工作台开始一个会话吧。",
                None,
                self.actions.on_workbench,
                &self.palette,
            ),
        )
    }
}

/// 定时任务页：暂未接入调度器，给出明确空状态。
#[derive(IntoElement)]
pub struct RoutinesPage {
    pub actions: PageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for RoutinesPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selection = cx.theme().sidebar_accent;
        page_frame(
            "routines",
            "定时任务",
            "循环与预约运行的任务",
            None,
            &self.palette,
            selection,
            self.motion_enabled,
            empty_state(
                IconName::CalendarClock,
                "还没有定时任务",
                "安排定时或循环任务后，可以在这里查看运行记录与下一次执行时间。",
                None,
                self.actions.on_workbench,
                &self.palette,
            ),
        )
    }
}

/// 用量页：只展示本地真实可核对的配置规模，不伪造 Token 数字。
#[derive(IntoElement)]
pub struct UsagePage {
    pub data: UsageData,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for UsagePage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let cards = v_flex()
            .w_full()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(stat_card(
                        "已启用插件",
                        &self.data.enabled_plugins.to_string(),
                        "本地插件清单",
                        &palette,
                        selection,
                    ))
                    .child(stat_card(
                        "可用 Agent",
                        &self.data.agents.to_string(),
                        "本地 Agent 目录",
                        &palette,
                        selection,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(stat_card(
                        "侧栏宽度",
                        &format!("{} px", self.data.sidebar_width),
                        "可在外观设置里调整",
                        &palette,
                        selection,
                    ))
                    .child(stat_card(
                        "外观模式",
                        &self.data.theme,
                        if self.data.reduce_motion {
                            "已开启减弱动态效果"
                        } else {
                            "动态效果已开启"
                        },
                        &palette,
                        selection,
                    )),
            );
        let note = div()
            .w_full()
            .text_xs()
            .text_color(palette.muted_text)
            .child("Token 消耗与套餐额度由接入的 Agent 服务提供，本地不展示估算数字。");

        page_frame(
            "usage",
            "用量",
            "本机配置与服务概览",
            None,
            &palette,
            selection,
            self.motion_enabled,
            v_flex()
                .w_full()
                .gap(px(16.))
                .child(cards)
                .child(note)
                .into_any_element(),
        )
    }
}

/// Bot 页：展示侧栏同一份 Bot 列表，并支持增删。
#[derive(IntoElement)]
pub struct BotPage {
    pub bots: Vec<String>,
    pub actions: BotPageActions,
    pub palette: ShellPalette,
    pub motion_enabled: bool,
}

impl RenderOnce for BotPage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = self.palette.clone();
        let selection = cx.theme().sidebar_accent;
        let body = if self.bots.is_empty() {
            let on_add = self.actions.on_add.clone();
            empty_state(
                IconName::Bot,
                "还没有 Bot",
                "新增的是本地配置里的 Bot 标签（尚未接入真实 Bot 运行时），它会同时出现在这里和侧栏的 Bot 分组中。",
                Some(EmptyPrimaryAction {
                    label: "新增 Bot",
                    icon: IconName::Plus,
                    on_click: Rc::new(move |event, window, cx| on_add(event, window, cx)),
                }),
                self.actions.on_workbench.clone(),
                &palette,
            )
        } else {
            let mut list = v_flex().w_full().gap(px(6.));
            for name in &self.bots {
                let id = ElementId::Name(SharedString::from(format!("kettu-bot-page-{name}")));
                let remove = self.actions.on_remove.clone();
                let remove_name = name.clone();
                list = list.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(selection.alpha(0.55))
                        .child(Icon::new(IconName::Bot).size_4())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(name.clone()),
                        )
                        .child(
                            Button::new(id)
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::X).size_3())
                                .tooltip("移除 Bot")
                                .on_click(move |event, window, cx| {
                                    remove(event, window, cx, remove_name.clone())
                                }),
                        ),
                );
            }
            let on_add = self.actions.on_add.clone();
            list.child(
                h_flex().child(
                    Button::new("kettu-bot-page-add")
                        .ghost()
                        .small()
                        .label("新增 Bot")
                        .icon(Icon::new(IconName::Plus).size_4())
                        .on_click(move |event, window, cx| on_add(event, window, cx)),
                ),
            )
            .into_any_element()
        };

        page_frame(
            "bot",
            "Bot",
            "本地 Bot 配置标签（尚未接入真实 Bot 运行时）",
            Some(format!("{} 个", self.bots.len())),
            &palette,
            selection,
            self.motion_enabled,
            body,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{OverviewData, UsageData};

    #[test]
    fn overview_and_usage_snapshots_are_plain_data() {
        let overview = OverviewData {
            enabled_plugins: 2,
            agents: 3,
            workspace: Some("melody".to_string()),
            session: None,
        };
        assert_eq!(overview.enabled_plugins, 2);
        assert_eq!(overview.workspace.as_deref(), Some("melody"));

        let usage = UsageData {
            enabled_plugins: 2,
            agents: 3,
            sidebar_width: 240,
            theme: "深色".to_string(),
            reduce_motion: false,
        };
        assert_eq!(usage.sidebar_width, 240);
        assert!(!usage.reduce_motion);
    }
}
