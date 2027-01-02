//! `ViewNode::MentionInput` 的渲染与触发识别（PL-19 / UI V3）。
//!
//! 一个「聊天 / 评论输入框」：多行正文 + `@`·`/` 触发候选浮层 + 附件芯片 +
//! 发送 / 停止按钮。宿主负责输入法、光标与候选浮层，插件只描述当前值、候选
//! 与忙碌态；权威值仍在插件手里（`value` 单向同步回输入框实体）。
//!
//! 事件与字段语义见 `docs/19` §4.4：
//!
//! - [`UiEvent::MentionQuery`]：光标前出现触发符后，查询串每次变化发一次
//!   （包含刚敲下 `@` 的空查询）；
//! - [`UiEvent::MentionSelected`]：点击候选，或在候选浮层打开时按回车；
//! - [`UiEvent::ComposerSubmitted`]：`submit_on_enter = true` 且候选未打开时回车，
//!   或点击发送按钮；
//! - [`UiEvent::ComposerCancelled`]：候选未打开时 Esc，或忙碌时点击停止按钮。
//!
//! Esc 的两级语义按规范实现：候选打开 → 只关候选（不发事件）；候选未开 →
//! 回传 `ComposerCancelled`。附件删除没有独立事件（协议未定义），芯片移除只
//! 影响宿主侧展示；插件下一帧若改写附件列表，移除状态自动失效。
//!
//! 键盘说明：GPUI 的按键动作先于 `on_key_down` 派发，因此 ↑/↓ 在移动候选
//! 高亮的同时输入框光标也会移动一格；回车走输入框自身的 `PressEnter` 事件，
//! 不会和候选确认重复。

use std::{cell::RefCell, collections::HashSet, rc::Rc};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Textarea, TextareaState},
    v_flex, Disableable as _, Icon, Sizable as _,
};
use gpui_kit::*;
use melody_plugin_api::{UiEvent, ViewSelectOption, MAX_MENTION_ATTACHMENTS};

use super::renderer::{PluginViewHost, ViewRenderContext, CARD_RADIUS, CONTROL_RADIUS};
use crate::theme_bridge::{CAPTION_FONT_SIZE, SMALL_FONT_SIZE};
use crate::ui::RADIUS_SM;

/// Kettu 候选行字号（`--text-row`）。
const MENTION_ROW_FONT_SIZE: f32 = 13.0;
/// Kettu 候选行高（`--text-control--line-height`）。
const MENTION_ROW_LINE_HEIGHT: f32 = 18.0;
/// Kettu 小号行高（`--text-small--line-height`）。
const SMALL_LINE_HEIGHT: f32 = 16.0;
/// Kettu 说明行高（`--text-caption--line-height`）。
const CAPTION_LINE_HEIGHT: f32 = 16.0;

/// 候选浮层的最大高度（超过后内部滚动）。
pub const MENTION_POPOVER_MAX_HEIGHT: f32 = 220.0;
/// 输入区最小高度：候选浮层用 `bottom(px(..))` 定位在输入区上方。
pub const MENTION_COMPOSER_MIN_HEIGHT: f32 = 92.0;
/// 一次提交最多 1 MiB 文本（与协议事件校验一致）。
pub const MAX_COMPOSER_TEXT_BYTES: usize = 1024 * 1024;

/// 提交按钮是否可用：有正文或附件，且正文不超过协议上限。
pub fn can_submit(text: &str, attachment_count: usize) -> bool {
    (text.len() <= MAX_COMPOSER_TEXT_BYTES) && (!text.trim().is_empty() || attachment_count > 0)
}

/// 一个提及触发。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionTrigger {
    /// 触发符（`@` / `/` 等单字符）。
    pub trigger: String,
    /// 触发符之后、光标之前的查询串（可为空）。
    pub query: String,
    /// 触发符在文本里的字节下标。
    pub start: usize,
}

impl MentionTrigger {
    /// 用于判定「候选是否被 Esc 关掉」的稳定签名。
    pub fn signature(&self) -> String {
        format!("{}{}", self.trigger, self.query)
    }
}

/// 从「光标之前的文本」里识别提及触发。
///
/// 规则：
/// - 只认 `@` 与 `/`；
/// - 触发符必须位于行首或空白之后（`a@b`、`email@example.com` 不算）；
/// - 触发符与光标之间不允许空白或换行（查询串只有一段）；
/// - 扫描到最近的空白就停，不会把上一行的触发符带进来。
pub fn detect_mention(text_before_cursor: &str) -> Option<MentionTrigger> {
    for (index, ch) in text_before_cursor.char_indices().rev() {
        match ch {
            '@' | '/' => {
                let starts_token = text_before_cursor[..index]
                    .chars()
                    .next_back()
                    .is_none_or(|previous| previous.is_whitespace());
                if !starts_token {
                    return None;
                }
                let query = &text_before_cursor[index + ch.len_utf8()..];
                if query.chars().any(char::is_whitespace) {
                    return None;
                }
                return Some(MentionTrigger {
                    trigger: ch.to_string(),
                    query: query.to_string(),
                    start: index,
                });
            }
            _ if ch.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}

/// 把候选高亮下标夹到 `0..len`；空候选返回 0。
pub fn clamp_highlight(index: usize, len: usize) -> usize {
    if len == 0 {
        0
    } else {
        index.min(len - 1)
    }
}

/// 上移一格（到头回绕到末尾）。
pub fn previous_highlight(index: usize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    if index == 0 {
        len - 1
    } else {
        index.min(len - 1) - 1
    }
}

/// 下移一格（到尾回绕到开头）。
pub fn next_highlight(index: usize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (index.min(len - 1) + 1) % len
}

/// 创建提及输入框实体的初始参数。
pub struct MentionSeed<'a> {
    /// 插件提交的当前文本（权威值）。
    pub value: &'a str,
    /// 占位文案。
    pub placeholder: Option<&'a str>,
    /// 回车是否直接提交。
    pub submit_on_enter: bool,
    /// 是否处于提交中。
    pub busy: bool,
}

/// 渲染层与事件订阅共享的可变状态。
///
/// 放在 `Rc<RefCell<_>>` 里：输入框实体的订阅回调（`'static`）与每帧渲染都要
/// 读写同一份候选态（是否打开、高亮第几项、刚被 Esc 关掉的是哪个查询）。
#[derive(Debug, Default)]
pub struct MentionShared {
    /// 候选浮层当前是否打开（渲染层每帧结算）。
    pub open: bool,
    /// 当前高亮的候选下标。
    pub highlight: usize,
    /// 最近一帧的候选列表（回车确认时按这个取 `value`）。
    pub suggestions: Vec<ViewSelectOption>,
    /// 最近一帧识别出的触发（诊断用）。
    pub trigger: Option<MentionTrigger>,
    /// 输入框当前文本（含用户尚未回声给插件的输入）。
    pub value: String,
    /// 插件最近一次提交的文本：只有它变化时才用插件值覆盖输入框。
    ///
    /// 旁路进程（sidecar）是异步的，用户每敲一个字都直接拿插件上一帧的
    /// `value` 回写会把刚输入的内容吞掉；这里记住插件上次的值，插件真的
    /// 改了（回显 / 清空 / 切换会话）才同步。
    pub plugin_value: String,
    /// 插件的回车语义。
    pub submit_on_enter: bool,
    /// 插件是否处于提交中。
    pub busy: bool,
    /// Esc 关掉的查询签名；查询变化后自动失效。
    pub dismissed: Option<String>,
    /// 最近一次上报给插件的查询（`(trigger, query)`），用于去重。
    pub last_query: Option<(String, String)>,
    /// 宿主侧已移除的附件（协议没有「移除附件」事件，仅影响展示）。
    pub removed_attachments: HashSet<String>,
    /// 附件列表签名：插件改写附件后，本地移除状态自动失效。
    pub attachments_signature: String,
}

/// 一个提及输入框的实体 + 共享状态。
#[derive(Clone)]
pub struct MentionEntry {
    /// 多行输入实体（按节点 id 缓存，不每帧重建）。
    pub entity: Entity<TextareaState>,
    /// 跨帧共享状态。
    pub shared: Rc<RefCell<MentionShared>>,
}

/// 渲染一个提及输入框。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_mention_input(
    id: &str,
    value: &str,
    placeholder: Option<&str>,
    attachments: &[String],
    suggestions: &[ViewSelectOption],
    submit_on_enter: bool,
    busy: bool,
    fused: bool,
    ctx: &ViewRenderContext<'_>,
    host: &mut dyn PluginViewHost,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let palette = ctx.palette;
    let entry = host.mention_entity(
        id,
        MentionSeed {
            value,
            placeholder,
            submit_on_enter,
            busy,
        },
        window,
        cx,
    );

    // 插件改了附件列表 → 本地「已移除」状态失效（以插件为权威）。
    let attachments_signature = attachments.join("\u{1f}");
    {
        let mut shared = entry.shared.borrow_mut();
        if shared.attachments_signature != attachments_signature {
            shared.attachments_signature = attachments_signature;
            shared.removed_attachments.clear();
        }
    }

    // 以输入框实体的实时文本为准识别触发（插件回声可能慢一帧）。
    let (live_value, cursor) = {
        let state = entry.entity.read(cx);
        let value = state.value().to_string();
        let cursor = state.cursor().min(value.len());
        (value, cursor)
    };
    let trigger = detect_mention(live_value.get(..cursor).unwrap_or(live_value.as_str()));
    let signature = trigger.as_ref().map(MentionTrigger::signature);
    let highlight = {
        let shared = entry.shared.borrow();
        let dismissed = signature
            .as_deref()
            .is_some_and(|signature| shared.dismissed.as_deref() == Some(signature));
        let open = trigger.is_some() && !suggestions.is_empty() && !busy && !dismissed;
        let highlight = clamp_highlight(shared.highlight, suggestions.len());
        drop(shared);

        let mut shared = entry.shared.borrow_mut();
        shared.open = open;
        shared.highlight = highlight;
        shared.suggestions = suggestions.to_vec();
        shared.trigger = trigger.clone();
        shared.value = live_value.clone();
        shared.submit_on_enter = submit_on_enter;
        shared.busy = busy;
        highlight
    };
    let open = entry.shared.borrow().open;

    // 忙碌时输入框只读；这里每帧同步一次（插件可以随时翻转 busy）。
    entry
        .entity
        .update(cx, |state, cx| state.set_readonly(busy, cx));

    let mut composer = v_flex().w_full().gap(px(8.));

    // ---- 附件芯片 ---------------------------------------------------------
    let visible_attachments: Vec<&String> = attachments
        .iter()
        .filter(|attachment| {
            !entry
                .shared
                .borrow()
                .removed_attachments
                .contains(*attachment)
        })
        .collect();
    if !visible_attachments.is_empty() {
        let mut row = h_flex().w_full().flex_wrap().gap(px(4.));
        for (index, attachment) in visible_attachments
            .into_iter()
            .take(MAX_MENTION_ATTACHMENTS)
            .enumerate()
        {
            let shared = Rc::clone(&entry.shared);
            let attachment_key = attachment.clone();
            let close = div()
                .id(SharedString::from(format!(
                    "plugin-mention-attachment-{id}-{index}"
                )))
                .flex_shrink_0()
                .size(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .hover(move |style| style.bg(palette.foreground.alpha(0.10)))
                .child(
                    Icon::new(IconName::X)
                        .with_size(px(9.))
                        .text_color(palette.muted),
                )
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    shared
                        .borrow_mut()
                        .removed_attachments
                        .insert(attachment_key.clone());
                    window.refresh();
                });
            row = row.child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .py(px(2.))
                    .rounded(px(RADIUS_SM))
                    .bg(palette.foreground.alpha(0.06))
                    .border_1()
                    .border_color(palette.border.alpha(0.65))
                    .child(
                        div()
                            .text_size(px(SMALL_FONT_SIZE))
                            .line_height(px(SMALL_LINE_HEIGHT))
                            .text_color(palette.foreground)
                            .child(attachment.clone()),
                    )
                    .child(close),
            );
        }
        composer = composer.child(row);
    }

    // ---- 候选浮层（绝对定位在输入区上方） --------------------------------
    let popover = open.then(|| {
        let mut list = v_flex().w_full().p(px(4.)).gap(px(1.));
        for (index, option) in suggestions.iter().enumerate() {
            let active = index == highlight;
            let on_event = ctx.on_event.clone();
            let event_id = id.to_string();
            let option_value = option.value.clone();
            let mut row = h_flex()
                .id(SharedString::from(format!(
                    "plugin-mention-option-{id}-{index}"
                )))
                .w_full()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(5.))
                .rounded(CONTROL_RADIUS)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    on_event(
                        UiEvent::MentionSelected {
                            id: event_id.clone(),
                            value: option_value.clone(),
                        },
                        window,
                        cx,
                    );
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(MENTION_ROW_FONT_SIZE))
                        .line_height(px(MENTION_ROW_LINE_HEIGHT))
                        .text_color(if active {
                            palette.foreground
                        } else {
                            palette.muted
                        })
                        .child(option.label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(CAPTION_FONT_SIZE))
                        .line_height(px(CAPTION_LINE_HEIGHT))
                        .text_color(palette.muted)
                        .child(option.value.clone()),
                );
            if active {
                row = row.bg(palette.foreground.alpha(0.08));
            } else {
                let hover = palette.foreground.alpha(0.05);
                row = row.hover(move |style| style.bg(hover));
            }
            list = list.child(row);
        }
        deferred(
            div()
                .id(SharedString::from(format!("plugin-mention-popover-{id}")))
                .absolute()
                .left_0()
                .right_0()
                // 贴住输入区顶边：多行附件芯片把输入区撑高时，弹层也跟着上移，
                // 不会压住输入框。`.bottom_full()` 以相对定位父容器为基准。
                .bottom_full()
                .max_h(px(MENTION_POPOVER_MAX_HEIGHT))
                .overflow_y_scroll()
                .rounded(CARD_RADIUS)
                .bg(palette.surface)
                .border_1()
                .border_color(palette.border)
                .child(list),
        )
        .into_any_element()
    });

    // ---- 输入区 + 发送 / 停止 --------------------------------------------
    let busy_now = entry.shared.borrow().busy;
    let can_send = can_submit(&live_value, attachments.len());
    let on_event = ctx.on_event.clone();
    let button_id = id.to_string();
    let mut action_button =
        Button::new(SharedString::from(format!("plugin-mention-action-{id}"))).flex_shrink_0();
    if busy_now {
        action_button = action_button
            .danger()
            .label("停止")
            .on_click(move |_, window, cx| {
                on_event(
                    UiEvent::ComposerCancelled {
                        id: button_id.clone(),
                    },
                    window,
                    cx,
                );
            });
    } else {
        action_button = action_button
            .primary()
            .label("发送")
            .disabled(!can_send)
            .on_click({
                let on_event = ctx.on_event.clone();
                let button_id = id.to_string();
                let text = live_value.clone();
                move |_, window, cx| {
                    on_event(
                        UiEvent::ComposerSubmitted {
                            id: button_id.clone(),
                            value: text.clone(),
                        },
                        window,
                        cx,
                    );
                }
            });
    }

    let input = div()
        .flex_1()
        .min_w_0()
        .min_h(px(MENTION_COMPOSER_MIN_HEIGHT))
        .child(Textarea::new(&entry.entity));

    let mut card = h_flex()
        .w_full()
        .items_end()
        .gap(px(8.))
        .p(px(8.))
        .rounded(CARD_RADIUS)
        .child(input)
        .child(action_button);
    if !fused {
        // `fused` 交给插件用 `Box` 把输入框与底部工具条合成一张 Composer 卡片：
        // 这里再画背景 / 边框就会出现「框中框」。
        card = card
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border);
    }

    // ---- 键盘：Esc 两级语义、候选 ↑/↓ 选择 -------------------------------
    let keyboard = Rc::clone(&entry.shared);
    let keyboard_event = ctx.on_event.clone();
    let keyboard_id = id.to_string();
    let mut wrapper =
        v_flex()
            .w_full()
            .relative()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let plain = event.keystroke.modifiers.number_of_modifiers() == 0;
                match key {
                    "escape" => {
                        let dismissed = {
                            let mut shared = keyboard.borrow_mut();
                            if shared.open {
                                if let Some(trigger) = shared.trigger.as_ref() {
                                    shared.dismissed = Some(trigger.signature());
                                }
                                shared.open = false;
                                true
                            } else {
                                false
                            }
                        };
                        if dismissed {
                            cx.stop_propagation();
                            window.refresh();
                        } else if !keyboard.borrow().busy {
                            keyboard_event(
                                UiEvent::ComposerCancelled {
                                    id: keyboard_id.clone(),
                                },
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    }
                    "up" if plain => {
                        let mut shared = keyboard.borrow_mut();
                        if shared.open && !shared.suggestions.is_empty() {
                            shared.highlight =
                                previous_highlight(shared.highlight, shared.suggestions.len());
                            drop(shared);
                            cx.stop_propagation();
                            window.refresh();
                        }
                    }
                    "down" if plain => {
                        let mut shared = keyboard.borrow_mut();
                        if shared.open && !shared.suggestions.is_empty() {
                            shared.highlight =
                                next_highlight(shared.highlight, shared.suggestions.len());
                            drop(shared);
                            cx.stop_propagation();
                            window.refresh();
                        }
                    }
                    // `submit_on_enter = true` 时回车由输入框的 `PressEnter` 事件处理；
                    // 只有 `false`（回车换行）时候选确认才走这里。
                    "enter" if plain && !keyboard.borrow().submit_on_enter => {
                        let selected = {
                            let shared = keyboard.borrow();
                            if shared.open {
                                shared
                                    .suggestions
                                    .get(shared.highlight)
                                    .map(|option| option.value.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(value) = selected {
                            keyboard_event(
                                UiEvent::MentionSelected {
                                    id: keyboard_id.clone(),
                                    value,
                                },
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                            window.refresh();
                        }
                    }
                    _ => {}
                }
            });

    if let Some(popover) = popover {
        wrapper = wrapper.child(popover);
    }
    wrapper.child(composer.child(card)).into_any_element()
}

#[cfg(test)]
mod tests {
    // 显式导入被测项，不用 `use super::*`：父模块的 `use gpui_kit::*` 会把
    // gpui 的 `test` 过程宏带进来，glob 再导出会让 `#[test]` 解析到那个宏上。
    use super::{
        can_submit, clamp_highlight, detect_mention, next_highlight, previous_highlight,
        MAX_COMPOSER_TEXT_BYTES,
    };

    fn trigger(text: &str) -> Option<(String, String)> {
        detect_mention(text).map(|found| (found.trigger, found.query))
    }

    #[test]
    fn detects_at_and_slash_triggers_at_token_start() {
        assert_eq!(trigger("你好 @"), Some(("@".to_string(), String::new())));
        assert_eq!(
            trigger("你好 @星音"),
            Some(("@".to_string(), "星音".to_string()))
        );
        assert_eq!(trigger("@abc"), Some(("@".to_string(), "abc".to_string())));
        assert_eq!(
            trigger(" /help"),
            Some(("/".to_string(), "help".to_string()))
        );
        // 光标停在触发符后、查询为空也要上报（刚敲下 `@`）。
        assert_eq!(trigger("hello @"), Some(("@".to_string(), String::new())));
    }

    #[test]
    fn ignores_triggers_inside_words_and_emails() {
        assert_eq!(trigger("a@b"), None);
        assert_eq!(trigger("email@example.com"), None);
        assert_eq!(trigger("路径/文件"), None);
        assert_eq!(trigger("@abc@def"), None);
        assert_eq!(trigger("没有触发符"), None);
    }

    #[test]
    fn stops_at_the_current_line() {
        assert_eq!(
            trigger("第一行\n@星音"),
            Some(("@".to_string(), "星音".to_string()))
        );
        // 触发符后出现空白 → 这段提及已经结束。
        assert_eq!(trigger("@星音 你好"), None);
        assert_eq!(trigger("第一行 @a\n第二行"), None);
    }

    #[test]
    fn highlight_navigation_wraps_around() {
        assert_eq!(clamp_highlight(5, 3), 2);
        assert_eq!(clamp_highlight(0, 0), 0);
        assert_eq!(previous_highlight(0, 3), 2);
        assert_eq!(previous_highlight(2, 3), 1);
        assert_eq!(next_highlight(2, 3), 0);
        assert_eq!(next_highlight(0, 3), 1);
        assert_eq!(next_highlight(4, 0), 0);
    }

    #[test]
    fn trigger_signature_changes_with_the_query() {
        let first = detect_mention("@星").unwrap_or_else(|| panic!("必须识别出提及"));
        assert_eq!(first.signature(), "@星");
        assert_ne!(first.signature(), "@星音");
    }

    #[test]
    fn submit_requires_text_or_attachments_and_respects_the_size_limit() {
        assert!(!can_submit("", 0));
        assert!(!can_submit("   ", 0));
        assert!(can_submit("你好", 0));
        assert!(can_submit("", 1));
        assert!(!can_submit(&"a".repeat(MAX_COMPOSER_TEXT_BYTES + 1), 1));
    }
}
