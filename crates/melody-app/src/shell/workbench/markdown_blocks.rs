//! 助手回复 Markdown 分段器：
//! - 超过 [`LONG_CODE_LINE_THRESHOLD`] 行的围栏代码块拆出为可折叠代码卡（默认显示前几行预览，支持展开/收起与复制）；
//! - `ui` / `ui chart` / `ui stats` / `ui points` / `ui table` 围栏块按 [`ReplyCardsMode`] 解析为内联卡片，
//!   格式不合法或被关闭时无损回退为原始 Markdown 代码块。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use melody_core::ReplyCardsMode;

/// 触发折叠的长代码块行数阈值（严格大于 20 行）。
pub const LONG_CODE_LINE_THRESHOLD: usize = 20;
/// 折叠状态下预览展示的代码行数。
pub const LONG_CODE_PREVIEW_LINES: usize = 8;

/// 拆解后的回复渲染片段。
#[derive(Debug, Clone, PartialEq)]
pub enum MarkdownSegment {
    /// 普通 Markdown 文本（交给 `TextView::markdown`）。
    Markdown(String),
    /// 超过 20 行的围栏代码块。
    LongCode {
        lang: Option<String>,
        code: String,
        line_count: usize,
        key: u64,
    },
    /// 内联 `ui` 卡片。
    ReplyCard(ReplyCardSpec),
}

/// 内联回复卡片数据。
#[derive(Debug, Clone, PartialEq)]
pub enum ReplyCardSpec {
    /// 横向柱状对比图。
    Chart {
        title: Option<String>,
        unit: Option<String>,
        rows: Vec<(String, f64)>,
    },
    /// 2–4 个关键指标卡。
    Stats {
        title: Option<String>,
        items: Vec<(String, String, Option<String>)>,
    },
    /// 要点清单卡。
    Points {
        title: Option<String>,
        items: Vec<(String, String, Option<String>)>,
    },
    /// 紧凑结构化表格卡。
    Table {
        title: Option<String>,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
}

/// 把助手 Markdown 拆分为普通文本、长代码块和内联卡片。
pub fn split_markdown_segments(md: &str, reply_cards: ReplyCardsMode) -> Vec<MarkdownSegment> {
    if md.is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = md.split_inclusive('\n').collect();
    let mut segments = Vec::new();
    let mut buf = String::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let Some((marker, fence_len, info)) = parse_opening_fence(trimmed) else {
            buf.push_str(line);
            i += 1;
            continue;
        };

        // 查找匹配的闭合围栏。
        let mut end = None;
        for (offset, candidate) in lines.iter().enumerate().skip(i + 1) {
            if is_closing_fence(candidate.trim_start(), marker, fence_len) {
                end = Some(offset);
                break;
            }
        }
        let Some(close_idx) = end else {
            // 流式输出尚未闭合的围栏先保持普通 Markdown，避免闪烁。
            buf.push_str(line);
            i += 1;
            continue;
        };

        let body: String = lines[i + 1..close_idx].concat();
        let raw_block: String = lines[i..=close_idx].concat();

        if let Some(card) = parse_ui_card(info, &body, reply_cards) {
            flush_markdown(&mut buf, &mut segments);
            segments.push(MarkdownSegment::ReplyCard(card));
            i = close_idx + 1;
            continue;
        }

        let line_count = count_code_lines(&body);
        if line_count > LONG_CODE_LINE_THRESHOLD && !is_ui_fence(info) {
            flush_markdown(&mut buf, &mut segments);
            let lang = info
                .split_whitespace()
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let trimmed_code = body.strip_suffix('\n').unwrap_or(&body).to_string();
            let mut hasher = DefaultHasher::new();
            i.hash(&mut hasher);
            lang.hash(&mut hasher);
            trimmed_code.hash(&mut hasher);
            segments.push(MarkdownSegment::LongCode {
                lang,
                code: trimmed_code,
                line_count,
                key: hasher.finish(),
            });
            i = close_idx + 1;
            continue;
        }

        buf.push_str(&raw_block);
        i = close_idx + 1;
    }

    flush_markdown(&mut buf, &mut segments);
    segments
}

fn flush_markdown(buf: &mut String, segments: &mut Vec<MarkdownSegment>) {
    if buf.trim().is_empty() {
        buf.clear();
        return;
    }
    segments.push(MarkdownSegment::Markdown(std::mem::take(buf)));
}

fn parse_opening_fence(trimmed: &str) -> Option<(char, usize, &str)> {
    let marker = trimmed.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let len = trimmed.chars().take_while(|c| *c == marker).count();
    if len < 3 {
        return None;
    }
    let info = trimmed[len..].trim();
    if marker == '`' && info.contains('`') {
        return None;
    }
    Some((marker, len, info))
}

fn is_closing_fence(trimmed: &str, marker: char, min_len: usize) -> bool {
    let len = trimmed.chars().take_while(|c| *c == marker).count();
    len >= min_len && trimmed[len..].trim().is_empty()
}

fn is_ui_fence(info: &str) -> bool {
    let mut parts = info.split_whitespace();
    matches!(parts.next(), Some("ui"))
}

fn count_code_lines(body: &str) -> usize {
    if body.is_empty() {
        return 0;
    }
    body.strip_suffix('\n').unwrap_or(body).split('\n').count()
}

fn parse_ui_card(info: &str, body: &str, mode: ReplyCardsMode) -> Option<ReplyCardSpec> {
    if mode == ReplyCardsMode::Off {
        return None;
    }
    let parts: Vec<&str> = info.split_whitespace().collect();
    if parts.first().copied() != Some("ui") {
        return None;
    }
    let kind = parts
        .get(1)
        .copied()
        .unwrap_or("points")
        .to_ascii_lowercase();

    let mut title = None;
    let mut unit = None;
    let mut explicit = false;
    let mut table_lines = Vec::new();
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('|') {
            table_lines.push(line);
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "title" if !val.is_empty() => title = Some(val.to_string()),
                "unit" if !val.is_empty() => unit = Some(val.to_string()),
                "show" | "explicit" | "request" => {
                    explicit = matches!(val.to_ascii_lowercase().as_str(), "true" | "1" | "yes");
                }
                _ => {}
            }
        }
    }

    if mode == ReplyCardsMode::OnRequest && !explicit {
        return None;
    }

    let (headers, rows) = parse_markdown_table(&table_lines)?;
    if rows.is_empty() {
        return None;
    }

    match kind.as_str() {
        "chart" => {
            let mut chart_rows = Vec::new();
            for row in rows {
                let label = row.first()?.trim().to_string();
                let num_str = row.get(1)?.trim().replace(',', "");
                let value = num_str.parse::<f64>().ok()?;
                if value.is_finite() {
                    chart_rows.push((label, value));
                }
            }
            (!chart_rows.is_empty()).then_some(ReplyCardSpec::Chart {
                title,
                unit,
                rows: chart_rows,
            })
        }
        "stats" => {
            let items: Vec<(String, String, Option<String>)> = rows
                .into_iter()
                .filter_map(|row| {
                    let name = row.first()?.trim().to_string();
                    let val = row.get(1)?.trim().to_string();
                    let delta = row
                        .get(2)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    (!name.is_empty() && !val.is_empty()).then_some((name, val, delta))
                })
                .collect();
            (!items.is_empty()).then_some(ReplyCardSpec::Stats { title, items })
        }
        "points" => {
            let items: Vec<(String, String, Option<String>)> = rows
                .into_iter()
                .filter_map(|row| {
                    let point = row.first()?.trim().to_string();
                    let why = row.get(1).map(|s| s.trim().to_string()).unwrap_or_default();
                    let fig = row
                        .get(2)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    (!point.is_empty()).then_some((point, why, fig))
                })
                .collect();
            (!items.is_empty()).then_some(ReplyCardSpec::Points { title, items })
        }
        "table" => Some(ReplyCardSpec::Table {
            title,
            headers,
            rows,
        }),
        _ => None,
    }
}

fn parse_markdown_table(lines: &[&str]) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    if lines.len() < 2 {
        return None;
    }
    let headers = split_table_row(lines[0]);
    if headers.is_empty() {
        return None;
    }
    let mut start = 1usize;
    if lines.get(1).is_some_and(|line| is_separator_row(line)) {
        start = 2;
    }
    let rows = lines[start..]
        .iter()
        .map(|line| split_table_row(line))
        .filter(|row| !row.is_empty())
        .collect();
    Some((headers, rows))
}

fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim().trim_matches('|');
    trimmed
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect()
}

fn is_separator_row(line: &str) -> bool {
    let trimmed = line.trim().trim_matches('|');
    !trimmed.is_empty()
        && trimmed.split('|').all(|cell| {
            let c = cell.trim();
            !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')
        })
}

/// 取代码前 `max_lines` 行作为折叠预览文本。
pub fn preview_code_lines(code: &str, max_lines: usize) -> String {
    code.lines().take(max_lines).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_long_code_block_over_twenty_lines() {
        let short = (1..=20)
            .map(|n| format!("let x{n} = {n};"))
            .collect::<Vec<_>>()
            .join("\n");
        let md_short = format!("前文\n\n```rust\n{short}\n```\n\n后文");
        assert!(
            matches!(
                split_markdown_segments(&md_short, ReplyCardsMode::Auto).as_slice(),
                [MarkdownSegment::Markdown(_)]
            ),
            "20 行以内保持原样"
        );

        let long = (1..=25)
            .map(|n| format!("let x{n} = {n};"))
            .collect::<Vec<_>>()
            .join("\n");
        let md_long = format!("前文\n\n```rust\n{long}\n```\n\n后文");
        let segs = split_markdown_segments(&md_long, ReplyCardsMode::Auto);
        assert_eq!(segs.len(), 3);
        match &segs[1] {
            MarkdownSegment::LongCode {
                lang, line_count, ..
            } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert_eq!(*line_count, 25);
            }
            other => panic!("expected LongCode, got {other:?}"),
        }
    }

    #[test]
    fn parses_ui_chart_and_stats_cards_and_respects_mode() {
        let md = "结果如下：\n```ui chart\ntitle: 耗时对比\nunit: ms\n| 项 | 耗时 |\n|---|---|\n| 搜索 | 180 |\n| 索引 | 420 |\n```";
        let auto = split_markdown_segments(md, ReplyCardsMode::Auto);
        assert_eq!(auto.len(), 2);
        assert!(matches!(
            &auto[1],
            MarkdownSegment::ReplyCard(ReplyCardSpec::Chart { title: Some(t), unit: Some(u), rows })
            if t == "耗时对比" && u == "ms" && rows.len() == 2
        ));

        let on_req = split_markdown_segments(md, ReplyCardsMode::OnRequest);
        assert!(matches!(on_req.as_slice(), [MarkdownSegment::Markdown(_)]));

        let off = split_markdown_segments(md, ReplyCardsMode::Off);
        assert!(matches!(off.as_slice(), [MarkdownSegment::Markdown(_)]));
    }

    #[test]
    fn parses_explicit_ui_stats_card_in_on_request_mode() {
        let md = "```ui stats\ntitle: 概览\nshow: true\n| 指标 | 数值 | 变化 |\n|---|---|---|\n| 测试 | 205 | +3 |\n| 警告 | 0 | |\n```";
        let segs = split_markdown_segments(md, ReplyCardsMode::OnRequest);
        assert!(matches!(
            segs.as_slice(),
            [MarkdownSegment::ReplyCard(ReplyCardSpec::Stats { items, .. })] if items.len() == 2
        ));
    }

    #[test]
    fn malformed_ui_block_and_unclosed_fence_fall_back_safely() {
        let bad = "```ui chart\ntitle: 坏数据\n| 项 | 值 |\n|---|---|\n| a | not_a_number |\n```";
        assert!(matches!(
            split_markdown_segments(bad, ReplyCardsMode::Auto).as_slice(),
            [MarkdownSegment::Markdown(_)]
        ));
        let unclosed = "说明\n```rust\nfn main() {}";
        assert!(matches!(
            split_markdown_segments(unclosed, ReplyCardsMode::Auto).as_slice(),
            [MarkdownSegment::Markdown(_)]
        ));
    }
}
