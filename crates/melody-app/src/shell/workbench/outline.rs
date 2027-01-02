//! 会话大纲与发送键长按菜单的纯模型。
//!
//! 这里不碰 GPUI 布局：大纲从对话块提炼「用户提示 + 助手 Markdown 标题 / 关键块」，
//! 带总数上限与诚实计数；滚动位置到激活项是纯函数；发送键长按状态机（450ms 阈值、
//! 松手、菜单选择）也可直接单测，供 `view.rs` 与 `home_composer.rs` 共用。

use std::time::Duration;

use crate::shell::workbench::chat::Block;

/// 大纲最多展示的条目数；超出时保留前 N 项，并用 [`Outline::total`] 如实报告总数。
pub(super) const MAX_OUTLINE_ENTRIES: usize = 32;
/// 发送键长按打开「立即发送 / 排队」菜单的阈值（对齐 Kettu `HOLD_MS = 450`）。
pub(super) const HOLD_MS: Duration = Duration::from_millis(450);
/// 阅读线：视口顶部往下这么多像素内的最后一段视为当前激活区。
pub(super) const READING_LINE_OFFSET: f32 = 56.0;
/// 大纲收起时左侧窄轨宽度（与正文留白配合，不压住消息正文）。
pub(super) const OUTLINE_RAIL_WIDTH: f32 = 26.0;
/// 大纲展开时左侧边栏宽度。
pub(super) const OUTLINE_PANEL_WIDTH: f32 = 220.0;
/// 展开侧栏距对话区左边缘的偏移。
pub(super) const OUTLINE_PANEL_LEFT: f32 = 8.0;
/// 展开侧栏与正文之间的呼吸间距。
pub(super) const OUTLINE_PANEL_GAP: f32 = 12.0;
/// 收起时对话正文左内边距：让出窄轨与间距。
pub(super) const OUTLINE_RAIL_GUTTER: f32 = 46.0;
/// 展开时对话正文左内边距：侧栏右缘 + 间距，正文随侧栏展开右移，不被遮挡。
pub(super) const OUTLINE_PANEL_GUTTER: f32 =
    OUTLINE_PANEL_LEFT + OUTLINE_PANEL_WIDTH + OUTLINE_PANEL_GAP;

/// 侧栏宽度按显隐进度在窄轨与展开宽度之间插值；越界夹紧，保证过渡有限且可逆。
pub(super) fn outline_panel_width(progress: f32) -> f32 {
    let t = progress.clamp(0.0, 1.0);
    OUTLINE_RAIL_WIDTH + (OUTLINE_PANEL_WIDTH - OUTLINE_RAIL_WIDTH) * t
}

/// 对话正文左内边距按显隐进度在窄轨留白与展开留白之间插值。
///
/// 始终比分栏右缘多出 [`OUTLINE_PANEL_GAP`]，过渡过程中也不会压住正文。
pub(super) fn outline_transcript_gutter(progress: f32) -> f32 {
    let t = progress.clamp(0.0, 1.0);
    OUTLINE_RAIL_GUTTER + (OUTLINE_PANEL_GUTTER - OUTLINE_RAIL_GUTTER) * t
}

// ── Kettu 大纲窄轨鱼眼几何（对照 `features/session/outline/rail.ts` + `message-outline.tsx`）──

/// 静止态刻线行高（px）。
pub const RAIL_REST_PITCH: f32 = 5.0;
/// 悬停展开态刻线行高（px）。
pub const RAIL_OPEN_PITCH: f32 = 10.0;
/// 静止态刻线长度（px）。
pub const RAIL_REST_LENGTH: f32 = 8.0;
/// 当前阅读项最小长度（px）。
pub const RAIL_READING_LENGTH: f32 = 14.0;
/// 悬停展开态刻线阶梯长度（距离指针 0 / 1 / 2 行的长度，其余取 [`RAIL_OPEN_LENGTH`]）。
pub const RAIL_OPEN_LENGTHS: [f32; 3] = [20.0, 15.0, 12.0];
/// 悬停展开态远离指针的刻线长度（px）。
pub const RAIL_OPEN_LENGTH: f32 = 10.0;

/// 计算刻线长度：与 Kettu `dashLength` 严格一致。
pub fn rail_dash_length(open: bool, distance: Option<usize>, reading: bool) -> f32 {
    let length = if !open {
        RAIL_REST_LENGTH
    } else if let Some(d) = distance {
        RAIL_OPEN_LENGTHS
            .get(d)
            .copied()
            .unwrap_or(RAIL_OPEN_LENGTH)
    } else {
        RAIL_OPEN_LENGTH
    };
    if reading {
        length.max(RAIL_READING_LENGTH)
    } else {
        length
    }
}

/// 根据展开进度（`0.0..=1.0`）插值刻线行高（`5px → 10px`）。
pub fn rail_dash_pitch(progress: f32) -> f32 {
    let t = progress.clamp(0.0, 1.0);
    RAIL_REST_PITCH + (RAIL_OPEN_PITCH - RAIL_REST_PITCH) * t
}

/// 大纲条目的来源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutlineKind {
    /// 用户提示词（首行完整预览）。
    Prompt,
    /// 助手回复里的 Markdown 标题。
    Heading,
    /// 助手回复没有标题时的首个关键块（首行正文）。
    KeyBlock,
}

/// 大纲里的一条可跳转项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OutlineEntry {
    /// 对应 `ChatState::blocks` 的下标；点击时滚到这个块。
    pub(super) block: usize,
    /// 条目来源。
    pub(super) kind: OutlineKind,
    /// Markdown 标题级别（1–6）；用户提示与关键块为 0。
    pub(super) level: u8,
    /// 展示文案（用户提示为首行完整文本，标题为标题文本）。
    pub(super) label: String,
    /// 真实创建时间戳（毫秒，UTC epoch；没有则不渲染时间）。
    pub(super) created_at: Option<i64>,
}

/// 对齐 Kettu `filter.ts` `rowTime`：当天显示 `HH:MM`，更早显示 `M月D日`。
pub(super) fn format_outline_time(at_ms: i64, now_ms: i64, offset_secs: i64) -> String {
    let local_at = at_ms.div_euclid(1000) + offset_secs;
    let local_now = now_ms.div_euclid(1000) + offset_secs;
    let at_day = local_at.div_euclid(86_400);
    let now_day = local_now.div_euclid(86_400);
    if at_day == now_day {
        let secs_in_day = local_at.rem_euclid(86_400);
        let hour = secs_in_day / 3600;
        let minute = (secs_in_day % 3600) / 60;
        format!("{hour:02}:{minute:02}")
    } else {
        let (_, month, day) = super::export::civil_from_days(at_day);
        format!("{month}月{day}日")
    }
}

/// 对齐 Kettu `alignOutlineList`：把目标行尽量居中对齐到悬停列表视口内，夹紧到 `[0, max_scroll]`。
pub(super) fn outline_hover_target_scroll(
    index: usize,
    row_count: usize,
    row_h: f32,
    list_pad: f32,
    visible_h: f32,
) -> f32 {
    if row_count == 0 || visible_h <= 0.0 {
        return 0.0;
    }
    let total_h = 2.0 * list_pad + row_count as f32 * row_h;
    let max_scroll = (total_h - visible_h).max(0.0);
    let center = list_pad + index.min(row_count - 1) as f32 * row_h + row_h * 0.5;
    (center - visible_h * 0.5).clamp(0.0, max_scroll)
}

/// 会话大纲：真实条目 + 截断前的真实总数。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Outline {
    /// 实际展示的条目（最多 [`MAX_OUTLINE_ENTRIES`] 条）。
    pub(super) entries: Vec<OutlineEntry>,
    /// 截断前的候选条目总数（诚实计数用）。
    pub(super) total: usize,
}

impl Outline {
    /// 是否没有任何可展示条目（空会话 / 只有工具块时必须如实隐藏）。
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 是否因上限截掉了条目。
    pub(super) fn is_truncated(&self) -> bool {
        self.total > self.entries.len()
    }

    /// 头部计数文案：未截断显示「N 项」，截断显示「M/N」。
    pub(super) fn count_label(&self) -> String {
        if self.is_truncated() {
            format!("{}/{}", self.entries.len(), self.total)
        } else {
            format!("{}", self.entries.len())
        }
    }

    /// 截断说明（未截断为 `None`）。
    pub(super) fn truncation_note(&self) -> Option<String> {
        self.is_truncated()
            .then(|| format!("仅显示前 {} 项 · 共 {} 项", self.entries.len(), self.total))
    }
}

/// 文本的第一条非空行（去掉首尾空白，保留整行内容）。
pub(super) fn first_line(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .unwrap_or_default()
}

/// 解析 Markdown 标题（跳过围栏代码块），返回 `(级别, 标题文本)`。
pub(super) fn markdown_headings(text: &str) -> Vec<(u8, String)> {
    let mut headings = Vec::new();
    let mut fence: Option<Fence> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(open) = fence.as_mut() {
            if closes_fence(trimmed, *open) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = opening_fence(trimmed) {
            fence = Some(open);
            continue;
        }
        if let Some((level, label)) = parse_heading(line) {
            headings.push((level, label));
        }
    }
    headings
}

/// 助手正文没有标题时的关键块：首个围栏代码块之外的非空行，清掉常见 Markdown 前缀。
fn key_block_label(text: &str) -> Option<String> {
    let mut fence: Option<Fence> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(open) = fence.as_mut() {
            if closes_fence(trimmed, *open) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = opening_fence(trimmed) {
            fence = Some(open);
            continue;
        }
        if trimmed.is_empty() || is_horizontal_rule(trimmed) {
            continue;
        }
        let cleaned = clean_inline_prefix(trimmed);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

/// 围栏代码块的开启标记（字符 + 连续长度）。
#[derive(Clone, Copy)]
struct Fence {
    marker: char,
    len: usize,
}

fn opening_fence(trimmed: &str) -> Option<Fence> {
    let marker = trimmed.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let len = trimmed.chars().take_while(|c| *c == marker).count();
    (len >= 3).then_some(Fence { marker, len })
}

fn closes_fence(trimmed: &str, fence: Fence) -> bool {
    let Some(found) = opening_fence(trimmed) else {
        return false;
    };
    found.marker == fence.marker && found.len >= fence.len
}

fn parse_heading(line: &str) -> Option<(u8, String)> {
    let trimmed = line.trim();
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = trimmed[level..].trim();
    if rest.is_empty() {
        return None;
    }
    // 只有 `#` 后面跟空白或行尾才是 ATX 标题（`#tag` 不是）。
    let raw = &trimmed[level..];
    if !raw.starts_with(char::is_whitespace) {
        return None;
    }
    let label = raw.trim().trim_end_matches('#').trim();
    if label.is_empty() {
        return None;
    }
    Some((level as u8, collapse_space(label)))
}

fn collapse_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_horizontal_rule(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|c| c == '-')
            || compact.chars().all(|c| c == '*')
            || compact.chars().all(|c| c == '_'))
}

fn clean_inline_prefix(line: &str) -> String {
    let mut rest = line.trim();
    loop {
        let before = rest;
        if let Some(stripped) = rest.strip_prefix('>') {
            rest = stripped.trim_start();
        }
        if let Some(stripped) = rest
            .strip_prefix("- ")
            .or_else(|| rest.strip_prefix("* "))
            .or_else(|| rest.strip_prefix("+ "))
        {
            rest = stripped.trim_start();
        }
        let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 {
            let after = &rest[digits..];
            if let Some(stripped) = after
                .strip_prefix(". ")
                .or_else(|| after.strip_prefix(") "))
            {
                rest = stripped.trim_start();
            }
        }
        if rest == before {
            break;
        }
    }
    collapse_space(rest.trim_matches(|c| c == '*' || c == '_'))
}

/// 从当前已加载的对话块构建大纲（支持可选精简摘要）。
///
/// 用户块取完整首行；助手块取围栏外所有 Markdown 标题，没有标题时按 `summaries`
/// 使用 `light_model::derive_outline_summary` 或首个关键块；工具 / 通知 / 委派块不生成条目。
pub(super) fn build_outline_with_summaries(blocks: &[Block], summaries: bool) -> Outline {
    let mut all: Vec<OutlineEntry> = Vec::new();
    for (block_index, block) in blocks.iter().enumerate() {
        match block {
            Block::User {
                text, created_at, ..
            } => {
                let label = first_line(text);
                if !label.is_empty() {
                    all.push(OutlineEntry {
                        block: block_index,
                        kind: OutlineKind::Prompt,
                        level: 0,
                        label,
                        created_at: *created_at,
                    });
                }
            }
            Block::Assistant(assistant) => {
                let headings = markdown_headings(&assistant.text);
                if headings.is_empty() {
                    let label = if summaries {
                        super::light_model::derive_outline_summary(&assistant.text)
                    } else {
                        key_block_label(&assistant.text)
                    };
                    if let Some(label) = label {
                        all.push(OutlineEntry {
                            block: block_index,
                            kind: OutlineKind::KeyBlock,
                            level: 0,
                            label,
                            created_at: assistant.created_at,
                        });
                    }
                } else {
                    for (level, label) in headings {
                        all.push(OutlineEntry {
                            block: block_index,
                            kind: OutlineKind::Heading,
                            level,
                            label,
                            created_at: assistant.created_at,
                        });
                    }
                }
            }
            Block::Tool { .. } | Block::Notice { .. } | Block::Delegation { .. } => {}
        }
    }
    let total = all.len();
    all.truncate(MAX_OUTLINE_ENTRIES);
    Outline {
        entries: all,
        total,
    }
}

/// 从当前已加载的对话块构建大纲（保留完整首行回退行为）。
#[cfg(test)]
pub(super) fn build_outline(blocks: &[Block]) -> Outline {
    build_outline_with_summaries(blocks, false)
}

/// 根据各条目所在块的可见顶部（视口坐标）与阅读线求当前激活条目。
///
/// `tops` 按大纲顺序排列，`(块下标, 可见顶部)`；同一助手块里的多个标题顶部相同，
/// 这时激活该块的首个条目，避免高亮在同块标题间乱跳。贴底时激活最后一项。
pub(super) fn active_entry(
    tops: &[(usize, f32)],
    reading_line: f32,
    at_bottom: bool,
) -> Option<usize> {
    if tops.is_empty() {
        return None;
    }
    if at_bottom {
        return Some(tops.len() - 1);
    }
    let mut active = None;
    let mut run_block: Option<usize> = None;
    for (index, &(block, top)) in tops.iter().enumerate() {
        if top > reading_line {
            break;
        }
        if run_block != Some(block) {
            active = Some(index);
            run_block = Some(block);
        }
    }
    Some(active.unwrap_or(0))
}

/// 发送菜单的锚点来源（主对话 Composer 或首页输入卡）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendOrigin {
    /// 沉底的主对话 Composer。
    Main,
    /// 新建对话页的居中输入卡。
    Home,
}

/// 长按菜单里选中的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SendMenuChoice {
    /// 立即发送：空闲时派发，运行中按既有规则插话。
    SendNow,
    /// 排队：即使会话空闲也进入队列。
    Queue,
    /// 关闭菜单，不发送。
    Cancel,
}

/// 长按状态机的阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HoldPhase {
    /// 没有按下，也没有菜单。
    #[default]
    Idle,
    /// 已按下，等待 450ms 阈值。
    Pressing,
    /// 已达到阈值，菜单打开。
    MenuOpen,
}

/// 松手后的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HoldRelease {
    /// 本来就没按住。
    Idle,
    /// 阈值前松手：按普通点击处理（立即发送，保持既有行为）。
    Click,
    /// 菜单已打开：这次松手不得触发发送。
    Suppress,
}

/// 发送键长按状态机：阈值、松手与菜单选择都是纯迁移。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct HoldState {
    phase: HoldPhase,
}

impl HoldState {
    #[cfg(test)]
    pub(super) fn phase(&self) -> HoldPhase {
        self.phase
    }

    pub(super) fn is_pressing(&self) -> bool {
        self.phase == HoldPhase::Pressing
    }

    pub(super) fn is_menu_open(&self) -> bool {
        self.phase == HoldPhase::MenuOpen
    }

    /// 按下发送键：开始计时。
    pub(super) fn press(&mut self) {
        self.phase = HoldPhase::Pressing;
    }

    /// 计时器到点：只有仍在按住且时长达到阈值才打开菜单。
    pub(super) fn tick(&mut self, held: Duration) -> bool {
        if self.phase == HoldPhase::Pressing && held >= HOLD_MS {
            self.phase = HoldPhase::MenuOpen;
            true
        } else {
            false
        }
    }

    /// 松手：阈值前是普通点击；菜单打开时吞掉这次点击；菜单保持打开等用户选择。
    pub(super) fn release(&mut self) -> HoldRelease {
        match self.phase {
            HoldPhase::Pressing => {
                self.phase = HoldPhase::Idle;
                HoldRelease::Click
            }
            HoldPhase::MenuOpen => HoldRelease::Suppress,
            HoldPhase::Idle => HoldRelease::Idle,
        }
    }

    /// 指针在阈值前离开 / 拖出按钮：取消本次长按，不算点击。
    pub(super) fn cancel_press(&mut self) {
        if self.phase == HoldPhase::Pressing {
            self.phase = HoldPhase::Idle;
        }
    }

    /// Esc / 切会话：彻底关掉菜单与计时。
    pub(super) fn cancel(&mut self) {
        self.phase = HoldPhase::Idle;
    }

    /// 选择菜单项：只有菜单打开时有效，选完回到空闲。
    pub(super) fn choose(&mut self, choice: SendMenuChoice) -> Option<SendMenuChoice> {
        if self.phase == HoldPhase::MenuOpen {
            self.phase = HoldPhase::Idle;
            Some(choice)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::workbench::chat::AssistantBlock;

    fn user(text: &str) -> Block {
        Block::User {
            text: text.to_string(),
            message_id: None,
            created_at: None,
        }
    }

    fn assistant(text: &str) -> Block {
        Block::Assistant(AssistantBlock {
            text: text.to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        })
    }

    #[test]
    fn first_line_keeps_the_full_first_non_empty_line() {
        assert_eq!(first_line("  第一行完整内容  \n第二行"), "第一行完整内容");
        assert_eq!(first_line("\n\n  \n第二段才非空"), "第二段才非空");
        assert_eq!(first_line("   "), "");
    }

    #[test]
    fn markdown_headings_skip_code_fences_and_keep_levels() {
        let text = "# 总览\n正文\n```rust\n## 不是标题\n```\n### 细节 #\n#tag 不算\n##  \n~~~\n# 也不是\n~~~\n## 收尾";
        let headings = markdown_headings(text);
        assert_eq!(
            headings,
            vec![
                (1, "总览".to_string()),
                (3, "细节".to_string()),
                (2, "收尾".to_string())
            ]
        );
    }

    #[test]
    fn build_outline_mixes_prompts_and_assistant_headings_without_tools() {
        let blocks = vec![
            Block::Tool {
                view: melody_engine::ToolCallView::default(),
                expanded: false,
            },
            user("第一条提示\n里面还有第二行"),
            Block::Notice {
                text: "引擎提示".to_string(),
            },
            assistant("## 方案\n说明\n### 步骤\n1. 做\n"),
            Block::Delegation {
                id: "d1".to_string(),
            },
        ];
        let outline = build_outline(&blocks);
        assert_eq!(outline.total, 3);
        assert_eq!(outline.entries.len(), 3);
        assert!(!outline.is_truncated());
        assert_eq!(outline.entries[0].kind, OutlineKind::Prompt);
        assert_eq!(outline.entries[0].block, 1);
        assert_eq!(outline.entries[0].label, "第一条提示");
        assert_eq!(outline.entries[1].kind, OutlineKind::Heading);
        assert_eq!(outline.entries[1].block, 3);
        assert_eq!(outline.entries[1].level, 2);
        assert_eq!(outline.entries[1].label, "方案");
        assert_eq!(outline.entries[2].level, 3);
    }

    #[test]
    fn assistant_without_headings_falls_back_to_first_key_block() {
        let outline = build_outline(&[
            user("问"),
            assistant("```\ncode\n```\n\n> - 关键结论在这里\n后续说明"),
        ]);
        assert_eq!(outline.entries.len(), 2);
        let key = &outline.entries[1];
        assert_eq!(key.kind, OutlineKind::KeyBlock);
        assert_eq!(key.level, 0);
        assert_eq!(key.block, 1);
        assert_eq!(key.label, "关键结论在这里");
    }

    #[test]
    fn empty_conversation_and_non_message_blocks_hide_the_outline() {
        assert!(build_outline(&[]).is_empty());
        let outline = build_outline(&[Block::Notice {
            text: "提示".to_string(),
        }]);
        assert!(outline.is_empty());
        assert_eq!(outline.total, 0);
        assert_eq!(outline.count_label(), "0");
        assert_eq!(outline.truncation_note(), None);
        // 纯代码 / 空正文不造条目。
        assert!(build_outline(&[assistant("```\nlet x = 1;\n```")]).is_empty());
    }

    #[test]
    fn outline_caps_entries_and_reports_the_honest_total() {
        let blocks: Vec<Block> = (0..MAX_OUTLINE_ENTRIES + 5)
            .map(|i| user(&format!("提示 {i}")))
            .collect();
        let outline = build_outline(&blocks);
        assert_eq!(outline.entries.len(), MAX_OUTLINE_ENTRIES);
        assert_eq!(outline.total, MAX_OUTLINE_ENTRIES + 5);
        assert!(outline.is_truncated());
        assert_eq!(
            outline.count_label(),
            format!("{MAX_OUTLINE_ENTRIES}/{}", MAX_OUTLINE_ENTRIES + 5)
        );
        assert_eq!(
            outline.truncation_note().as_deref(),
            Some(
                format!(
                    "仅显示前 {MAX_OUTLINE_ENTRIES} 项 · 共 {} 项",
                    MAX_OUTLINE_ENTRIES + 5
                )
                .as_str()
            )
        );
        assert_eq!(
            outline.entries[0].label, "提示 0",
            "截断保留最早的条目，顺序不变"
        );
    }

    #[test]
    fn outline_geometry_reserves_gutter_and_interpolates_finitely() {
        assert_eq!(outline_panel_width(0.0), OUTLINE_RAIL_WIDTH);
        assert_eq!(outline_panel_width(1.0), OUTLINE_PANEL_WIDTH);
        assert_eq!(outline_transcript_gutter(0.0), OUTLINE_RAIL_GUTTER);
        assert_eq!(outline_transcript_gutter(1.0), OUTLINE_PANEL_GUTTER);
        // 越界输入夹紧，进度 0→1 时宽度与留白单调递增。
        assert_eq!(outline_panel_width(-1.0), OUTLINE_RAIL_WIDTH);
        assert_eq!(outline_panel_width(2.0), OUTLINE_PANEL_WIDTH);
        assert_eq!(outline_transcript_gutter(-1.0), OUTLINE_RAIL_GUTTER);
        assert_eq!(outline_transcript_gutter(2.0), OUTLINE_PANEL_GUTTER);
        let mut last_width = 0.0;
        let mut last_gutter = 0.0;
        for step in 0..=10 {
            let progress = step as f32 / 10.0;
            let width = outline_panel_width(progress);
            let gutter = outline_transcript_gutter(progress);
            assert!(width > last_width || step == 0);
            assert!(gutter > last_gutter || step == 0);
            assert!(
                gutter >= OUTLINE_PANEL_LEFT + width + 0.01,
                "进度 {progress} 时正文留白 {gutter} 必须让开侧栏右缘 {}",
                OUTLINE_PANEL_LEFT + width
            );
            last_width = width;
            last_gutter = gutter;
        }
        const {
            assert!(
                OUTLINE_PANEL_GUTTER
                    >= OUTLINE_PANEL_LEFT + OUTLINE_PANEL_WIDTH + OUTLINE_PANEL_GAP,
                "展开留白至少要覆盖侧栏右缘与间距"
            );
        }
    }

    #[test]
    fn active_entry_picks_the_last_block_past_the_reading_line() {
        let tops = [(0usize, 10.0f32), (1, 120.0), (2, 300.0)];
        assert_eq!(active_entry(&tops, 72.0, false), Some(0));
        assert_eq!(active_entry(&tops, 150.0, false), Some(1));
        assert_eq!(active_entry(&tops, 999.0, false), Some(2));
        // 贴底时激活最后一项，即使其顶部还在阅读线下方。
        assert_eq!(active_entry(&tops, 20.0, true), Some(2));
        assert_eq!(active_entry(&[], 72.0, false), None);
        // 同一助手块的多个标题共享顶部：激活该块首个条目。
        let same_block = [(0usize, 10.0f32), (2, 200.0), (2, 200.0), (2, 200.0)];
        assert_eq!(active_entry(&same_block, 500.0, false), Some(1));
    }

    #[test]
    fn hold_state_machine_covers_threshold_release_and_selection() {
        let mut hold = HoldState::default();
        assert_eq!(hold.phase(), HoldPhase::Idle);

        // 阈值前松手就是普通点击。
        hold.press();
        assert_eq!(hold.phase(), HoldPhase::Pressing);
        assert!(!hold.tick(HOLD_MS - Duration::from_millis(1)));
        assert!(!hold.is_menu_open());
        assert_eq!(hold.release(), HoldRelease::Click);
        assert_eq!(hold.phase(), HoldPhase::Idle);
        assert_eq!(hold.release(), HoldRelease::Idle);

        // 达到 450ms 才打开菜单；松手吞掉点击且菜单保持打开。
        hold.press();
        assert!(hold.tick(HOLD_MS));
        assert!(hold.is_menu_open());
        assert!(!hold.tick(HOLD_MS));
        assert_eq!(hold.release(), HoldRelease::Suppress);
        assert!(hold.is_menu_open(), "松手不关菜单，等用户选择");
        assert_eq!(
            hold.choose(SendMenuChoice::Queue),
            Some(SendMenuChoice::Queue)
        );
        assert_eq!(hold.phase(), HoldPhase::Idle);
        assert_eq!(hold.choose(SendMenuChoice::SendNow), None);

        // 再次打开后选立即发送 / 取消同样回到空闲。
        hold.press();
        assert!(hold.tick(HOLD_MS));
        assert_eq!(
            hold.choose(SendMenuChoice::SendNow),
            Some(SendMenuChoice::SendNow)
        );
        assert_eq!(hold.phase(), HoldPhase::Idle);
        hold.press();
        assert!(hold.tick(HOLD_MS));
        assert_eq!(
            hold.choose(SendMenuChoice::Cancel),
            Some(SendMenuChoice::Cancel)
        );
        assert_eq!(hold.phase(), HoldPhase::Idle);

        // 阈值前拖出 / 取消不算点击；Esc 彻底关菜单。
        hold.press();
        hold.cancel_press();
        assert_eq!(hold.phase(), HoldPhase::Idle);
        assert_eq!(hold.release(), HoldRelease::Idle);
        hold.press();
        assert!(hold.tick(HOLD_MS));
        hold.cancel();
        assert_eq!(hold.phase(), HoldPhase::Idle);
        assert!(!hold.is_menu_open());
    }

    #[test]
    fn format_outline_time_matches_kettu_today_and_earlier_days() {
        // UTC+8 2027-01-02 03:11:00 = UTC 2027-01-01 19:11:00
        let offset = 8 * 3600;
        let now_ms = 1_798_830_660_000_i64;
        // 同一天 UTC+8 01:05:00
        let same_day_ms = now_ms - (2 * 3600 + 6 * 60) * 1000;
        assert_eq!(format_outline_time(same_day_ms, now_ms, offset), "01:05");
        // 前一天 UTC+8 2027-01-01 23:50:00
        let prev_day_ms = now_ms - (3 * 3600 + 21 * 60) * 1000;
        assert_eq!(format_outline_time(prev_day_ms, now_ms, offset), "1月1日");
        // 2026-12-28 UTC+8
        let dec28_ms = now_ms - 5 * 86_400 * 1000;
        assert_eq!(format_outline_time(dec28_ms, now_ms, offset), "12月28日");
    }

    #[test]
    fn outline_hover_target_scroll_centers_and_clamps() {
        // 20 行 × 33px + 2*5px = 670px，视口 320px → max_scroll = 350px
        assert_eq!(outline_hover_target_scroll(0, 20, 33.0, 5.0, 320.0), 0.0);
        let mid = outline_hover_target_scroll(10, 20, 33.0, 5.0, 320.0);
        assert!((mid - 191.5).abs() < 1e-3, "mid={mid}");
        assert_eq!(outline_hover_target_scroll(19, 20, 33.0, 5.0, 320.0), 350.0);
        // 短列表不滚动
        assert_eq!(outline_hover_target_scroll(2, 5, 33.0, 5.0, 320.0), 0.0);
    }
}
