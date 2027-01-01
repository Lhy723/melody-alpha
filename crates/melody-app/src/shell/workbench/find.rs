//! 会话内查找：从对话流实时统计命中、游标步进与高亮分段。
//!
//! 只做纯数据与字符串处理，不碰 GPUI：命中按块内视觉顺序排列（用户正文、
//! 助手正文），步进在首尾回绕；匹配大小写不敏感并保留原始字节偏移，供渲染层
//! 用 `StyledText` 的高亮 run 精确标出命中区间。

use std::ops::Range;

use super::chat::Block;

/// 可查找的文本字段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FindField {
    /// 用户气泡正文。
    UserText,
    /// 助手回复正文（Markdown 原文）。
    AssistantText,
}

/// 一次命中：第 `block` 个块、`field` 字段里的原始字节区间 `start..end`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FindMatch {
    pub block: usize,
    pub field: FindField,
    pub start: usize,
    pub end: usize,
}

/// 一次查询的全部命中（按块与字段顺序排列）。
#[derive(Clone, Debug, Default)]
pub(super) struct FindResults {
    pub query: String,
    pub matches: Vec<FindMatch>,
}

/// 单个字段里的高亮范围与当前激活命中的局部下标。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FindHighlight {
    pub ranges: Vec<Range<usize>>,
    /// 激活命中在 `ranges` 里的下标；该字段没有当前命中时为 `None`。
    pub active: Option<usize>,
}

/// 传给渲染层的查找叠加层。
#[derive(Clone, Copy)]
pub(super) struct FindOverlay<'a> {
    pub results: &'a FindResults,
    pub cursor: Option<usize>,
}

impl FindOverlay<'_> {
    /// 当前块、当前字段的高亮范围（没有命中时为 `None`）。
    pub fn highlight(&self, block: usize, field: FindField) -> Option<FindHighlight> {
        self.results.highlight(block, field, self.cursor)
    }
}

/// 步进方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FindDirection {
    Next,
    Previous,
}

impl FindResults {
    /// 在 `blocks` 里查找 `query`：大小写不敏感、非重叠、按视觉顺序。
    pub fn compute(blocks: &[Block], query: &str) -> Self {
        let query = query.trim();
        if query.is_empty() {
            return Self::default();
        }
        let needle = fold(query).text;
        if needle.is_empty() {
            return Self::default();
        }
        let mut matches = Vec::new();
        for (block, item) in blocks.iter().enumerate() {
            match item {
                Block::User { text, .. } => {
                    collect_matches(&mut matches, block, FindField::UserText, text, &needle);
                }
                Block::Assistant(assistant) => {
                    collect_matches(
                        &mut matches,
                        block,
                        FindField::AssistantText,
                        &assistant.text,
                        &needle,
                    );
                }
                _ => {}
            }
        }
        Self {
            query: query.to_string(),
            matches,
        }
    }

    pub fn total(&self) -> usize {
        self.matches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }

    /// 某块某字段的高亮范围；该字段没有命中时返回 `None`。
    pub fn highlight(
        &self,
        block: usize,
        field: FindField,
        cursor: Option<usize>,
    ) -> Option<FindHighlight> {
        let mut ranges = Vec::new();
        let mut active = None;
        for (index, found) in self.matches.iter().enumerate() {
            if found.block == block && found.field == field {
                if Some(index) == cursor {
                    active = Some(ranges.len());
                }
                ranges.push(found.start..found.end);
            }
        }
        (!ranges.is_empty()).then_some(FindHighlight { ranges, active })
    }

    /// 当前游标所在的块下标（步进滚动用）。
    pub fn cursor_block(&self, cursor: Option<usize>) -> Option<usize> {
        let cursor = cursor?;
        self.matches.get(cursor).map(|found| found.block)
    }

    /// 查找条的计数文案：空查询为空串，无命中为「无结果」，否则 `当前 / 总数`。
    pub fn count_label(&self, cursor: Option<usize>) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        let total = self.matches.len();
        if total == 0 {
            return "无结果".to_string();
        }
        let current = cursor
            .filter(|index| *index < total)
            .map(|index| index + 1)
            .unwrap_or(0);
        format!("{current} / {total}")
    }
}

/// 步进一个命中：`Next` 前进、`Previous` 后退，首尾回绕；空结果返回 `None`。
pub(super) fn step_cursor(
    total: usize,
    current: Option<usize>,
    direction: FindDirection,
) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let current = current.filter(|index| *index < total);
    Some(match (direction, current) {
        (_, None) => match direction {
            FindDirection::Next => 0,
            FindDirection::Previous => total - 1,
        },
        (FindDirection::Next, Some(index)) => (index + 1) % total,
        (FindDirection::Previous, Some(index)) => (index + total - 1) % total,
    })
}

/// 高亮片段的类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HighlightKind {
    Inactive,
    Active,
}

/// 一段连续文本：要么是普通文本，要么是某次命中。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HighlightSegment<'a> {
    pub text: &'a str,
    pub kind: Option<HighlightKind>,
}

/// 把整段文本按命中范围切成首尾相接的片段，供 `StyledText` 拼 run 用。
pub(super) fn highlight_segments<'a>(
    text: &'a str,
    ranges: &[Range<usize>],
    active: Option<usize>,
) -> Vec<HighlightSegment<'a>> {
    let mut segments = Vec::new();
    let mut at = 0usize;
    for (index, range) in ranges.iter().enumerate() {
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        if start < at || end <= start {
            continue;
        }
        if start > at {
            segments.push(HighlightSegment {
                text: &text[at..start],
                kind: None,
            });
        }
        segments.push(HighlightSegment {
            text: &text[start..end],
            kind: Some(if Some(index) == active {
                HighlightKind::Active
            } else {
                HighlightKind::Inactive
            }),
        });
        at = end;
    }
    if at < text.len() {
        segments.push(HighlightSegment {
            text: &text[at..],
            kind: None,
        });
    }
    if segments.is_empty() && !text.is_empty() {
        segments.push(HighlightSegment { text, kind: None });
    }
    segments
}

/// 折叠后的文本，以及每个折叠字节位置对应的原文字节位置。
struct Folded {
    text: String,
    from: Vec<usize>,
}

/// 逐字符小写折叠（保留每个折叠字节到原字符起点的映射）。
fn fold(text: &str) -> Folded {
    let mut folded = String::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len() + 1);
    for (index, ch) in text.char_indices() {
        for lower in ch.to_lowercase() {
            let len = lower.len_utf8();
            folded.push(lower);
            for _ in 0..len {
                from.push(index);
            }
        }
    }
    from.push(text.len());
    Folded { text: folded, from }
}

fn original_start(folded: &Folded, index: usize) -> usize {
    folded
        .from
        .get(index)
        .copied()
        .unwrap_or_else(|| folded.from.last().copied().unwrap_or(0))
}

fn original_end(folded: &Folded, index: usize, text_len: usize) -> usize {
    if index >= folded.text.len() {
        return text_len;
    }
    let start = folded.from[index];
    let previous = index
        .checked_sub(1)
        .and_then(|at| folded.from.get(at).copied());
    if previous.is_none_or(|previous| start > previous) {
        return start;
    }
    // 结束位置落在同一个原字符的多字符小写展开里：把整个原字符算进命中。
    if let Some(mapped) = folded
        .from
        .iter()
        .take(folded.text.len())
        .skip(index + 1)
        .copied()
        .find(|mapped| *mapped > start)
    {
        return mapped;
    }
    text_len
}

fn find_ranges(text: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let folded = fold(text);
    let mut ranges = Vec::new();
    let mut at = 0usize;
    while at < folded.text.len() {
        let Some(offset) = folded.text[at..].find(needle) else {
            break;
        };
        let start = at + offset;
        let end = start + needle.len();
        let original_start = original_start(&folded, start);
        let original_end = original_end(&folded, end, text.len());
        if original_end > original_start {
            ranges.push(original_start..original_end);
        }
        at = end;
    }
    ranges
}

fn collect_matches(
    matches: &mut Vec<FindMatch>,
    block: usize,
    field: FindField,
    text: &str,
    needle: &str,
) {
    for range in find_ranges(text, needle) {
        matches.push(FindMatch {
            block,
            field,
            start: range.start,
            end: range.end,
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use crate::shell::workbench::chat::AssistantBlock;
    use melody_engine::ToolCallView;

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

    fn tool(title: &str) -> Block {
        Block::Tool {
            view: ToolCallView {
                title: title.to_string(),
                ..ToolCallView::default()
            },
            expanded: false,
        }
    }

    #[test]
    fn finds_user_and_assistant_text_case_insensitively_in_order() {
        let blocks = vec![
            user("Apple and apple"),
            tool("apple"),
            assistant("An apple pie"),
        ];
        let results = FindResults::compute(&blocks, "  APPLE ");
        assert_eq!(results.total(), 3);
        let slices: Vec<&str> = results
            .matches
            .iter()
            .map(|found| {
                let text = match found.field {
                    FindField::UserText => "Apple and apple",
                    FindField::AssistantText => "An apple pie",
                };
                &text[found.start..found.end]
            })
            .collect();
        assert_eq!(slices, vec!["Apple", "apple", "apple"]);
        assert_eq!(results.matches[0].block, 0);
        assert_eq!(results.matches[1].block, 0);
        assert_eq!(results.matches[2].block, 2);
        assert_eq!(results.matches[0].start, 0);
        assert_eq!(results.matches[0].end, 5);
        assert_eq!(results.matches[1].start, 10);
        assert_eq!(results.matches[1].end, 15);
        assert_eq!(results.matches[2].start, 3);
        assert_eq!(results.matches[2].end, 8);
        // 工具卡片不参与会话正文查找。
        assert!(results.matches.iter().all(|found| found.block != 1));
        assert_eq!(results.count_label(Some(0)), "1 / 3");
        assert_eq!(results.count_label(Some(2)), "3 / 3");
    }

    #[test]
    fn matches_multibyte_text_with_original_byte_offsets() {
        let blocks = vec![user("你好 Melody，MELODY")];
        let results = FindResults::compute(&blocks, "melody");
        assert_eq!(results.total(), 2);
        assert_eq!(results.matches[0].start, 7);
        assert_eq!(results.matches[0].end, 13);
        assert_eq!(results.matches[1].start, 16);
        assert_eq!(results.matches[1].end, 22);
        let text = "你好 Melody，MELODY";
        assert_eq!(
            &text[results.matches[0].start..results.matches[0].end],
            "Melody"
        );
        assert_eq!(
            &text[results.matches[1].start..results.matches[1].end],
            "MELODY"
        );
    }

    #[test]
    fn empty_query_and_no_matches_report_honestly() {
        let blocks = vec![user("hello"), assistant("world")];
        let empty = FindResults::compute(&blocks, "   ");
        assert!(empty.is_empty());
        assert_eq!(empty.count_label(None), "");

        let missing = FindResults::compute(&blocks, "absent");
        assert!(missing.is_empty());
        assert_eq!(missing.count_label(None), "无结果");
        assert!(missing.highlight(0, FindField::UserText, None).is_none());
    }

    #[test]
    fn step_cursor_wraps_in_both_directions() {
        assert_eq!(step_cursor(0, None, FindDirection::Next), None);
        assert_eq!(step_cursor(0, Some(0), FindDirection::Previous), None);
        // 没有当前游标：前进落在第一个，后退落在最后一个。
        assert_eq!(step_cursor(3, None, FindDirection::Next), Some(0));
        assert_eq!(step_cursor(3, None, FindDirection::Previous), Some(2));
        // 正向首尾回绕。
        assert_eq!(step_cursor(3, Some(0), FindDirection::Next), Some(1));
        assert_eq!(step_cursor(3, Some(2), FindDirection::Next), Some(0));
        // 反向首尾回绕。
        assert_eq!(step_cursor(3, Some(1), FindDirection::Previous), Some(0));
        assert_eq!(step_cursor(3, Some(0), FindDirection::Previous), Some(2));
        // 单个命中原地回绕。
        assert_eq!(step_cursor(1, Some(0), FindDirection::Next), Some(0));
        assert_eq!(step_cursor(1, Some(0), FindDirection::Previous), Some(0));
        // 越界游标按「无当前游标」处理。
        assert_eq!(step_cursor(3, Some(9), FindDirection::Next), Some(0));
        assert_eq!(step_cursor(3, Some(9), FindDirection::Previous), Some(2));
    }

    #[test]
    fn highlight_marks_only_the_active_range() {
        let results = FindResults::compute(&[user("a abc abc z")], "abc");
        assert_eq!(results.total(), 2);
        let highlight = results
            .highlight(0, FindField::UserText, Some(1))
            .expect("应有命中");
        assert_eq!(highlight.active, Some(1));
        assert_eq!(highlight.ranges, vec![2..5, 6..9]);
        let segments = highlight_segments("a abc abc z", &highlight.ranges, highlight.active);
        let joined: String = segments.iter().map(|segment| segment.text).collect();
        assert_eq!(joined, "a abc abc z");
        assert_eq!(
            segments
                .iter()
                .map(|segment| (segment.text, segment.kind))
                .collect::<Vec<_>>(),
            vec![
                ("a ", None),
                ("abc", Some(HighlightKind::Inactive)),
                (" ", None),
                ("abc", Some(HighlightKind::Active)),
                (" z", None),
            ]
        );
        // 另一个块里的命中只算未激活范围。
        let other = results.highlight(1, FindField::UserText, Some(1));
        assert!(other.is_none());
        assert_eq!(results.cursor_block(Some(1)), Some(0));
        assert_eq!(results.cursor_block(Some(9)), None);
    }
}
