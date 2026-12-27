//! 消息、代码块与工具卡复制动作：统一的载荷提取、结果状态与短时反馈。
//!
//! 文本归一化 / 截断、复制结果与有限时长的反馈状态都是可直接单测的纯函数；
//! GPUI 部分只负责把同一个状态画成图标与文字。

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, Icon, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::plugins::renderer::TokenPalette;

/// 「已复制」反馈保留时长（对齐 Kettu `CopyAction` 的 1500ms）。
pub(crate) const COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1500);
/// 「复制失败」反馈保留时长：比成功提示多留一会儿，保证能看清失败结果。
pub(crate) const COPY_FAILURE_DURATION: Duration = Duration::from_millis(2500);
/// 消息正文复制的字符上限；超出按字符边界截断，避免超大消息拖慢剪贴板。
pub(crate) const MESSAGE_COPY_MAX_CHARS: usize = 200_000;
/// 代码块复制的字符上限。
pub(crate) const CODE_COPY_MAX_CHARS: usize = 100_000;
/// 工具卡入参 / 输出 / 内容的字符上限（引擎预览本身已限长，这里再兜底）。
pub(crate) const TOOL_COPY_MAX_CHARS: usize = 200_000;

/// 一次复制请求要写入的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CopyPayload {
    /// 实际写入剪贴板的文本。
    pub(crate) text: String,
    /// 是否因超过上限被截断。
    pub(crate) truncated: bool,
}

/// 一次复制动作的结果：界面只根据它决定反馈，不猜平台行为。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyOutcome {
    /// 已写入剪贴板。
    Copied,
    /// 没有可复制的内容（空白文本 / 空代码块）。
    Empty,
    /// 写入后回读不一致：平台剪贴板不可用。
    Unavailable,
}

/// 复制按钮展示的反馈阶段。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CopyPhase {
    /// 未复制 / 反馈已收起。
    #[default]
    Idle,
    /// 已复制（短暂展示勾选与「已复制」）。
    Copied,
    /// 复制失败（如实提示剪贴板不可用）。
    Failed,
}

/// 复制反馈的目标：同一个会话里按消息块 / 代码块 / 工具卡片段区分。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CopyTarget {
    /// 用户消息。
    UserMessage { block: usize },
    /// 助手回复。
    AssistantMessage { block: usize },
    /// 助手 Markdown 里的一个围栏代码块（`key` 取源码 span 起点，稳定唯一）。
    CodeBlock { block: usize, key: u64 },
    /// 工具卡片的入参（原始输入 / 命令 / 路径）。
    ToolInput { block: usize },
    /// 工具卡片的原始输出。
    ToolOutput { block: usize },
    /// 工具卡片的文本内容。
    ToolContent { block: usize },
}

/// 反馈阶段保持时长；空闲为 0。
pub(crate) fn feedback_duration(phase: CopyPhase) -> Duration {
    match phase {
        CopyPhase::Idle => Duration::ZERO,
        CopyPhase::Copied => COPY_FEEDBACK_DURATION,
        CopyPhase::Failed => COPY_FAILURE_DURATION,
    }
}

/// 反馈文字：空闲无提示，成功「已复制」，失败如实说「复制失败」。
pub(crate) fn feedback_label(phase: CopyPhase) -> Option<&'static str> {
    match phase {
        CopyPhase::Idle => None,
        CopyPhase::Copied => Some("已复制"),
        CopyPhase::Failed => Some("复制失败"),
    }
}

/// 轻量判断是否有可复制内容：渲染帧只做无分配检查，归一化与截断留到点击时。
pub(crate) fn has_copyable_text(raw: &str) -> bool {
    raw.chars().any(|ch| !ch.is_whitespace())
}

/// 提取复制载荷：统一换行、去掉首尾空白；空白内容返回 `None`；
/// 超过 `max_chars` 个字符时按字符边界截断并标记 `truncated`。
pub(crate) fn extract_copy_payload(raw: &str, max_chars: usize) -> Option<CopyPayload> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() || max_chars == 0 {
        return None;
    }
    if trimmed.chars().count() <= max_chars {
        return Some(CopyPayload {
            text: trimmed.to_string(),
            truncated: false,
        });
    }
    Some(CopyPayload {
        text: trimmed.chars().take(max_chars).collect(),
        truncated: true,
    })
}

/// 用户提示 / 助手 Markdown 的复制载荷。
pub(crate) fn message_copy_payload(text: &str) -> Option<CopyPayload> {
    extract_copy_payload(text, MESSAGE_COPY_MAX_CHARS)
}

/// 工具卡入参 / 输出 / 内容的复制载荷：统一换行、去首尾空白，空白返回 `None`。
pub(crate) fn tool_copy_payload(raw: &str) -> Option<CopyPayload> {
    extract_copy_payload(raw, TOOL_COPY_MAX_CHARS)
}

/// 代码块复制载荷：裁掉首尾空行与行尾空白，但保留每行缩进（缩进是代码的一部分）。
pub(crate) fn code_copy_payload(code: &str) -> Option<CopyPayload> {
    let normalized = code.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = trim_code_block(&normalized);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= CODE_COPY_MAX_CHARS {
        return Some(CopyPayload {
            text: trimmed.to_string(),
            truncated: false,
        });
    }
    Some(CopyPayload {
        text: trimmed.chars().take(CODE_COPY_MAX_CHARS).collect(),
        truncated: true,
    })
}

/// 只裁掉代码块开头的空行与尾部的空白 / 空行；第一行的缩进必须留住。
fn trim_code_block(raw: &str) -> &str {
    let mut rest = raw.trim_end_matches([' ', '\t', '\n']);
    loop {
        let line_end = rest.find('\n').unwrap_or(rest.len());
        if !rest[..line_end].trim().is_empty() {
            return rest;
        }
        if line_end == rest.len() {
            return "";
        }
        rest = &rest[line_end + 1..];
    }
}

/// 代码块缺少源码 span 时的稳定键（FNV-1a 64 位），同一个块跨帧一致。
pub(crate) fn stable_text_key(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 依据写入后的回读结果判定是否真的复制成功。
#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn verify_readback(expected: &str, read: Option<String>) -> CopyOutcome {
    match read {
        Some(written) if written == expected => CopyOutcome::Copied,
        _ => CopyOutcome::Unavailable,
    }
}

/// 写入剪贴板并尽量确认结果；成功时返回 [`CopyOutcome::Copied`]。
///
/// macOS / Windows 的剪贴板写入同步可见，回读不一致即视为不可用；Linux 的
/// GPUI 后端在 Wayland 下拿不到自己刚写的 selection，回读会误报失败，因此
/// 只在可可靠回读的平台上校验。
pub(crate) fn write_clipboard_checked(cx: &mut App, text: &str) -> CopyOutcome {
    if text.is_empty() {
        return CopyOutcome::Empty;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        verify_readback(text, cx.read_from_clipboard().and_then(|item| item.text()))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        CopyOutcome::Copied
    }
}

/// 单个复制目标的短时反馈状态（纯数据，不碰 GPUI）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CopyFeedback {
    phase: CopyPhase,
    generation: u64,
    started: Option<Instant>,
}

impl CopyFeedback {
    /// 记录一次复制结果；`generation` 由调用方单调分配，旧计时器凭代次失配自动失效。
    pub(crate) fn record(&mut self, outcome: CopyOutcome, now: Instant, generation: u64) {
        self.generation = generation;
        self.phase = match outcome {
            CopyOutcome::Copied => CopyPhase::Copied,
            CopyOutcome::Unavailable => CopyPhase::Failed,
            CopyOutcome::Empty => CopyPhase::Idle,
        };
        self.started = (self.phase != CopyPhase::Idle).then_some(now);
    }

    /// 当前记录的原始阶段（不按时间判断）。
    pub(crate) fn phase(&self) -> CopyPhase {
        self.phase
    }

    /// 某一时刻应展示的阶段：超过反馈时长后自动回到空闲。
    pub(crate) fn phase_at(&self, now: Instant) -> CopyPhase {
        let (CopyPhase::Copied | CopyPhase::Failed, Some(started)) = (self.phase, self.started)
        else {
            return CopyPhase::Idle;
        };
        if now.saturating_duration_since(started) >= feedback_duration(self.phase) {
            CopyPhase::Idle
        } else {
            self.phase
        }
    }

    /// 超时回调：仅当代次仍匹配（期间没有新的复制）时回到空闲。
    pub(crate) fn expire(&mut self, generation: u64) -> bool {
        if self.generation != generation || self.phase == CopyPhase::Idle {
            return false;
        }
        self.phase = CopyPhase::Idle;
        self.started = None;
        true
    }
}

/// 复制按钮的展示配置（各调用点只管位置与文案，交互与反馈统一）。
pub(super) struct CopyButtonSpec<'a> {
    /// 元素 id（同屏唯一；代码块按消息下标 + 源码位置编号）。
    pub(super) id: SharedString,
    /// 空闲时的无障碍标签与 tooltip，如「复制消息」「复制代码」。
    pub(super) idle_label: &'static str,
    /// 当前反馈阶段。
    pub(super) phase: CopyPhase,
    /// 反馈时是否在图标旁显示「已复制 / 复制失败」文字。
    pub(super) show_text: bool,
    /// 空闲时是否显示「复制」文字（否则只显示图标）。
    pub(super) show_idle_text: bool,
    /// 没有可复制内容时禁用点击并降低不透明度。
    pub(super) enabled: bool,
    /// 紧凑图标槽（用户消息右侧 16px 槽位）：固定 16×16、无内边距。
    pub(super) compact: bool,
    /// 图标边长。
    pub(super) icon_size: Pixels,
    pub(super) palette: &'a TokenPalette,
    pub(super) reduce_motion: bool,
}

/// 统一的复制按钮：可聚焦命名的按钮 + 勾选 / 失败图标与短时文字反馈。
///
/// 反馈淡入是有限时长动画，`reduce_motion` 下直接瞬切；显隐与位置由调用点
/// 决定（用户消息悬停槽位、助手消息操作行、代码块右上角）。
pub(super) fn copy_button(
    spec: CopyButtonSpec<'_>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let CopyButtonSpec {
        id,
        idle_label,
        phase,
        show_text,
        show_idle_text,
        enabled,
        compact,
        icon_size,
        palette,
        reduce_motion,
    } = spec;
    let aria_label = feedback_label(phase).unwrap_or(idle_label);
    // 空闲态不在子元素上写死颜色，让图标与文字继承按钮的悬停文字色；
    // 只有成功 / 失败反馈才覆盖为 success / danger。
    let feedback_color = match phase {
        CopyPhase::Copied => Some(palette.success),
        CopyPhase::Failed => Some(palette.danger),
        CopyPhase::Idle => None,
    };
    let icon_name = if phase == CopyPhase::Copied {
        IconName::Check
    } else {
        IconName::Copy
    };
    let mut icon = Icon::new(icon_name).with_size(icon_size);
    if let Some(color) = feedback_color {
        icon = icon.text_color(color);
    }
    let mut content = h_flex().items_center().gap(px(3.));
    content = content.child(icon);
    if show_text {
        let label = match phase {
            CopyPhase::Idle if show_idle_text => Some("复制"),
            _ => feedback_label(phase),
        };
        if let Some(label) = label {
            let mut text = div().text_size(px(11.));
            if let Some(color) = feedback_color {
                text = text.text_color(color);
            }
            let text = text.child(label);
            content = content.child(if phase == CopyPhase::Idle {
                text.into_any_element()
            } else {
                crate::motion::animated_fade(
                    SharedString::from(format!("{id}-feedback")),
                    !reduce_motion,
                    text,
                )
            });
        }
    }
    let hover_bg = palette.muted.alpha(0.14);
    let hover_color = palette.foreground;
    let button_text_color = feedback_color.unwrap_or(palette.muted);
    let button = div()
        .id(id.clone())
        .role(Role::Button)
        .aria_label(aria_label)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(if !compact && !show_text { 6. } else { 4. }))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(button_text_color)
        .when(compact, |this| this.size(px(16.)))
        .when(!compact && !show_text, |this| this.size(px(28.)))
        .when(!compact && show_text, |this| this.px(px(5.)).py(px(2.)))
        .when(!enabled, |this| this.opacity(0.4).cursor_default())
        .hover(move |style| {
            if enabled {
                match feedback_color {
                    Some(color) => style.bg(hover_bg).text_color(color),
                    None => style.bg(hover_bg).text_color(hover_color),
                }
            } else {
                style
            }
        })
        .tooltip(move |window, cx| Tooltip::new(aria_label).build(window, cx))
        .child(content);
    if enabled {
        button.on_click(move |_, window, cx| on_click(window, cx))
    } else {
        button
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::time::{Duration, Instant};

    use super::{
        code_copy_payload, extract_copy_payload, feedback_duration, feedback_label,
        has_copyable_text, message_copy_payload, stable_text_key, tool_copy_payload,
        verify_readback, CopyFeedback, CopyOutcome, CopyPhase, CODE_COPY_MAX_CHARS,
        COPY_FAILURE_DURATION, COPY_FEEDBACK_DURATION, MESSAGE_COPY_MAX_CHARS, TOOL_COPY_MAX_CHARS,
    };

    #[test]
    fn copy_payload_trims_cap_by_chars_and_rejects_empty() {
        let payload = extract_copy_payload("  hello\r\nworld  ", 100).expect("应可复制");
        assert_eq!(payload.text, "hello\nworld");
        assert!(!payload.truncated);

        assert!(extract_copy_payload("", 100).is_none());
        assert!(extract_copy_payload(" \n\t\r\n ", 100).is_none());
        assert!(
            extract_copy_payload("abc", 0).is_none(),
            "上限为 0 视为不可复制"
        );

        let exact = extract_copy_payload("abc", 3).expect("恰好等于上限不截断");
        assert_eq!(exact.text, "abc");
        assert!(!exact.truncated);

        let capped = extract_copy_payload("你好世界", 2).expect("按字符截断");
        assert_eq!(capped.text, "你好");
        assert!(capped.truncated);

        let message =
            message_copy_payload(&"a".repeat(MESSAGE_COPY_MAX_CHARS + 5)).expect("长消息");
        assert_eq!(message.text.chars().count(), MESSAGE_COPY_MAX_CHARS);
        assert!(message.truncated);

        assert!(has_copyable_text("你好"));
        assert!(has_copyable_text("  \n x "));
        assert!(!has_copyable_text(""));
        assert!(!has_copyable_text(" \n\t\r\n "));
    }

    #[test]
    fn tool_payload_trims_edges_keeps_internal_layout_and_rejects_blank() {
        let input = tool_copy_payload("  {\n  \"command\": \"ls -la\"\n}\n").expect("入参");
        assert_eq!(input.text, "{\n  \"command\": \"ls -la\"\n}");
        assert!(!input.truncated);

        let output = tool_copy_payload("\r\n第一行\r\n  第二行\r\n").expect("输出");
        assert_eq!(output.text, "第一行\n  第二行");
        assert!(!output.truncated);

        assert!(tool_copy_payload("").is_none());
        assert!(tool_copy_payload(" \n\t\r\n ").is_none());

        let long = tool_copy_payload(&"字".repeat(TOOL_COPY_MAX_CHARS + 3)).expect("长输出");
        assert_eq!(long.text.chars().count(), TOOL_COPY_MAX_CHARS);
        assert!(long.truncated);
    }

    #[test]
    fn code_payload_keeps_indentation_and_drops_blank_edges() {
        let payload = code_copy_payload("\n    let x = 1;\n    x + 1\n\n").expect("代码块");
        assert_eq!(payload.text, "    let x = 1;\n    x + 1");
        assert!(!payload.truncated);
        assert!(
            code_copy_payload(" \n\t\n").is_none(),
            "只有空白的代码块不可复制"
        );
        assert!(code_copy_payload("").is_none());

        let long = code_copy_payload(&"x".repeat(CODE_COPY_MAX_CHARS + 1)).expect("长代码");
        assert_eq!(long.text.chars().count(), CODE_COPY_MAX_CHARS);
        assert!(long.truncated);
    }

    #[test]
    fn copied_feedback_expires_after_duration_and_restarts_on_new_copy() {
        let start = Instant::now();
        let mut feedback = CopyFeedback::default();
        assert_eq!(feedback.phase_at(start), CopyPhase::Idle);

        let first_generation = 1;
        feedback.record(CopyOutcome::Copied, start, first_generation);
        assert_eq!(feedback.phase(), CopyPhase::Copied);
        assert_eq!(
            feedback.phase_at(start + COPY_FEEDBACK_DURATION - Duration::from_millis(1)),
            CopyPhase::Copied
        );
        assert_eq!(
            feedback.phase_at(start + COPY_FEEDBACK_DURATION),
            CopyPhase::Idle,
            "1.5s 后自动回到空闲"
        );

        // 期间再次复制会重置计时并换新代次，旧超时任务不得提前收掉新反馈。
        let second_start = start + Duration::from_millis(600);
        let second_generation = 2;
        feedback.record(CopyOutcome::Copied, second_start, second_generation);
        assert!(!feedback.expire(first_generation), "旧代次已失效");
        assert_eq!(feedback.phase(), CopyPhase::Copied);
        assert_eq!(
            feedback.phase_at(second_start + Duration::from_millis(1400)),
            CopyPhase::Copied,
            "重新计时后 1.4s 仍应显示已复制"
        );
        assert!(feedback.expire(second_generation));
        assert_eq!(feedback.phase(), CopyPhase::Idle);
        assert!(!feedback.expire(second_generation), "重复超时是空操作");
    }

    #[test]
    fn unavailable_feedback_is_honest_and_clears_after_timeout() {
        let start = Instant::now();
        let mut feedback = CopyFeedback::default();
        let generation = 1;
        feedback.record(CopyOutcome::Unavailable, start, generation);
        assert_eq!(feedback.phase(), CopyPhase::Failed);
        assert_eq!(feedback_label(CopyPhase::Failed), Some("复制失败"));
        assert_eq!(
            feedback.phase_at(start + COPY_FAILURE_DURATION - Duration::from_millis(1)),
            CopyPhase::Failed
        );
        assert_eq!(
            feedback.phase_at(start + COPY_FAILURE_DURATION),
            CopyPhase::Idle
        );
        assert!(feedback.expire(generation));

        let empty_generation = 2;
        feedback.record(CopyOutcome::Empty, start, empty_generation);
        assert_eq!(feedback.phase(), CopyPhase::Idle, "空载荷不假装复制成功");
        assert_ne!(feedback_label(CopyPhase::Idle), Some("已复制"));
        assert!(!feedback.expire(empty_generation));
    }

    #[test]
    fn readback_mismatch_reports_unavailable() {
        assert_eq!(
            verify_readback("hello", Some("hello".to_string())),
            CopyOutcome::Copied
        );
        assert_eq!(
            verify_readback("hello", Some("other".to_string())),
            CopyOutcome::Unavailable
        );
        assert_eq!(verify_readback("hello", None), CopyOutcome::Unavailable);
    }

    #[test]
    fn feedback_labels_and_durations_are_explicit() {
        assert_eq!(feedback_label(CopyPhase::Idle), None);
        assert_eq!(feedback_label(CopyPhase::Copied), Some("已复制"));
        assert_eq!(feedback_label(CopyPhase::Failed), Some("复制失败"));
        assert_eq!(feedback_duration(CopyPhase::Idle), Duration::ZERO);
        assert_eq!(feedback_duration(CopyPhase::Copied), COPY_FEEDBACK_DURATION);
        assert_eq!(feedback_duration(CopyPhase::Failed), COPY_FAILURE_DURATION);
        assert_ne!(stable_text_key("a"), stable_text_key("b"));
        assert_eq!(stable_text_key("same"), stable_text_key("same"));
    }
}
