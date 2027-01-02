//! 轻量任务与模型显示辅助：
//! - 模型显示行格式化（`model_line_show_*`、`model_line_full_source`）与底栏指示器格式化；
//! - 会话标题本地确定性生成、日期占位符替换（`{{YYYY}}` 等）与常见上游英文标题中文化；
//! - 大纲消息精简摘要；
//! - 可选轻量模型 HTTP 调用（读 `MELODY_LIGHT_MODEL_URL` / `ANTHROPIC_API_KEY` / `OPENAI_API_KEY`，
//!   绝不记录任何密钥；未配置密钥时安静跳过，不阻断主流程）。

use std::time::Duration;

use melody_core::{ChatSettings, ModelLinePart};
use melody_engine::TurnUsage;
use serde_json::{json, Value};

const LIGHT_MODEL_TIMEOUT: Duration = Duration::from_secs(12);
const LIGHT_MODEL_MAX_BYTES: u64 = 64 * 1024;

/// 一张云厂商配额卡片的精简摘要（用于按当前会话的 Agent / 模型匹配底栏指示器）。
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaChipSummary {
    pub card_id: String,
    pub card_title: String,
    pub window_label: String,
    pub used_percent: f32,
}

/// 仅返回与当前会话 `agent_id` 或模型名真正匹配的配额卡片（不匹配时返回 `None`，绝不张冠李戴）。
pub fn match_quota_for_session(
    quotas: &[QuotaChipSummary],
    agent_id: &str,
    model_id: Option<&str>,
    model_label: &str,
) -> Option<(String, f32)> {
    let agent = agent_id.to_ascii_lowercase();
    let model = format!(
        "{} {}",
        model_id.unwrap_or_default().to_ascii_lowercase(),
        model_label.to_ascii_lowercase()
    );
    let matches_card = |card: &QuotaChipSummary| -> bool {
        let id = card.card_id.to_ascii_lowercase();
        let vendor = id.strip_prefix("opencode:").unwrap_or(&id);
        match vendor {
            "codex" => {
                agent.contains("codex") || model.contains("codex") || model.contains("openai-codex")
            }
            "antigravity" => agent.contains("antigravity") || model.contains("gemini"),
            "kimi" | "kimi-code" => agent.contains("kimi") || model.contains("kimi"),
            "cursor" => agent.contains("cursor"),
            "kiro" => agent.contains("kiro"),
            "minimax" => agent.contains("minimax") || model.contains("minimax"),
            "cline" => agent.contains("cline"),
            "codebuddy" => agent.contains("codebuddy"),
            "devin" => agent.contains("devin"),
            "grok" => agent.contains("grok") || model.contains("grok"),
            "copilot" => agent.contains("copilot") || model.contains("copilot"),
            "deepseek" => agent.contains("deepseek") || model.contains("deepseek"),
            "moonshot" => agent.contains("moonshot") || model.contains("moonshot"),
            "openrouter" => model.contains("openrouter"),
            "glm" | "zai" => model.contains("glm") || model.contains("z.ai"),
            "opencode-go" | "opencode" => agent.contains("opencode") || model.contains("opencode"),
            "factory" | "droid" => agent.contains("factory") || agent.contains("droid"),
            other => agent.contains(other) || model.contains(other),
        }
    };
    let card = quotas.iter().find(|c| matches_card(c))?;
    Some((
        format!("{} {}", card.card_title, card.window_label),
        card.used_percent,
    ))
}

/// 轻量模型调用配置。
#[derive(Debug, Clone)]
pub struct LightModelConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key: String,
    pub kind: LightModelKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightModelKind {
    Anthropic,
    OpenAi,
}

impl LightModelConfig {
    /// 从环境变量（以及用户在设置页指定的思考翻译模型覆盖）读取配置。
    pub fn from_env(model_override: &str) -> Option<Self> {
        let model_override = model_override.trim();
        let env_model = std::env::var("MELODY_LIGHT_MODEL").ok();
        let env_model = env_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Ok(key) = std::env::var("ANTHROPIC_API_KEY") {
            let key = key.trim();
            if !key.is_empty() {
                let base = std::env::var("MELODY_LIGHT_MODEL_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "https://api.anthropic.com/v1/messages".to_string());
                let model = if !model_override.is_empty() {
                    model_override.to_string()
                } else {
                    env_model.unwrap_or("claude-3-5-haiku-latest").to_string()
                };
                return Some(Self {
                    endpoint: base,
                    model,
                    api_key: key.to_string(),
                    kind: LightModelKind::Anthropic,
                });
            }
        }

        if let Ok(key) = std::env::var("OPENAI_API_KEY") {
            let key = key.trim();
            if !key.is_empty() {
                let base = std::env::var("MELODY_LIGHT_MODEL_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "https://api.openai.com/v1/chat/completions".to_string());
                let model = if !model_override.is_empty() {
                    model_override.to_string()
                } else {
                    env_model.unwrap_or("gpt-4o-mini").to_string()
                };
                return Some(Self {
                    endpoint: base,
                    model,
                    api_key: key.to_string(),
                    kind: LightModelKind::OpenAi,
                });
            }
        }

        None
    }
}

/// 调用轻量模型（只读/无副作用文本任务：建议下一条、翻译思考内容、标题精炼）。
pub fn call_light_model(config: &LightModelConfig, system: &str, prompt: &str) -> Option<String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(LIGHT_MODEL_TIMEOUT))
        .max_redirects(0)
        .build()
        .new_agent();

    let (body, text) = match config.kind {
        LightModelKind::Anthropic => {
            let payload = json!({
                "model": config.model,
                "max_tokens": 180,
                "system": system,
                "messages": [{ "role": "user", "content": prompt }],
            });
            let mut resp = agent
                .post(&config.endpoint)
                .header("content-type", "application/json")
                .header("x-api-key", &config.api_key)
                .header("anthropic-version", "2023-06-01")
                .send(payload.to_string())
                .ok()?;
            let raw = resp
                .body_mut()
                .with_config()
                .limit(LIGHT_MODEL_MAX_BYTES)
                .read_to_string()
                .ok()?;
            let parsed: Value = serde_json::from_str(&raw).ok()?;
            let out = parsed
                .get("content")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            (payload, out)
        }
        LightModelKind::OpenAi => {
            let payload = json!({
                "model": config.model,
                "max_tokens": 180,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": prompt }
                ],
            });
            let mut resp = agent
                .post(&config.endpoint)
                .header("content-type", "application/json")
                .header("authorization", &format!("Bearer {}", config.api_key))
                .send(payload.to_string())
                .ok()?;
            let raw = resp
                .body_mut()
                .with_config()
                .limit(LIGHT_MODEL_MAX_BYTES)
                .read_to_string()
                .ok()?;
            let parsed: Value = serde_json::from_str(&raw).ok()?;
            let out = parsed
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("message"))
                .and_then(|msg| msg.get("content"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            (payload, out)
        }
    };
    let _ = body;
    text
}

/// 生成下一条输入建议（仅在配置了轻量模型 API Key 时发出请求）。
pub fn suggest_next_prompt(
    config: &LightModelConfig,
    last_user: &str,
    last_assistant: &str,
) -> Option<String> {
    if last_assistant.trim().is_empty() {
        return None;
    }
    let user_snip = truncate_chars(last_user.trim(), 240);
    let asst_snip = truncate_chars(last_assistant.trim(), 600);
    let prompt = format!(
        "用户刚刚说：{user_snip}\n助手回复：{asst_snip}\n\n请预测用户最可能输入的下一条简短指令（中文，不超过 24 个字，不加引号、不加解释，只输出指令本身）。"
    );
    call_light_model(config, "你是简洁的对话补全助手。", &prompt)
        .map(|s| {
            s.lines()
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(['"', '\'', '「', '」', '`'])
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(&s, 40))
}

/// 翻译思考块内容（仅在配置了轻量模型 API Key 且检测到外语占比高时调用）。
pub fn translate_thinking(config: &LightModelConfig, thinking: &str) -> Option<String> {
    let text = thinking.trim();
    if text.is_empty() || !looks_mostly_ascii_english(text) {
        return None;
    }
    let clipped = truncate_chars(text, 1200);
    call_light_model(
        config,
        "你是技术翻译助手，将英文推理过程准确简洁地翻译为简体中文，保留代码和专有名词。",
        &clipped,
    )
}

/// 按设置格式化来源字符串（`full_source`: `网关 · 上游` vs `最近一家`）。
pub fn format_source_label(source: &str, gateway: Option<&str>, full_source: bool) -> String {
    let src = source.trim();
    let gw = gateway.map(str::trim).filter(|s| !s.is_empty());
    match (full_source, gw) {
        (true, Some(g)) if !src.is_empty() && !g.eq_ignore_ascii_case(src) => {
            format!("{g} · {src}")
        }
        (false, Some(g)) if src.is_empty() => g.to_string(),
        _ => src.to_string(),
    }
}

/// 按 [`ChatSettings`] 的顺序与显隐返回模型显示行片段 `(part, text)`。
pub fn model_line_tokens(
    model: &str,
    effort: Option<&str>,
    source: Option<&str>,
    gateway: Option<&str>,
    settings: &ChatSettings,
) -> Vec<(ModelLinePart, String)> {
    let mut order: Vec<ModelLinePart> = settings.model_line_order.clone();
    for part in ModelLinePart::ALL {
        if !order.contains(&part) {
            order.push(part);
        }
    }
    let mut out = Vec::with_capacity(3);
    for part in order {
        match part {
            ModelLinePart::Model if settings.model_line_show_model && !model.trim().is_empty() => {
                out.push((part, model.trim().to_string()));
            }
            ModelLinePart::Effort if settings.model_line_show_effort => {
                if let Some(eff) = effort.map(str::trim).filter(|s| !s.is_empty()) {
                    out.push((part, eff.to_string()));
                }
            }
            ModelLinePart::Source if settings.model_line_show_source => {
                if let Some(src) = source
                    .map(|s| format_source_label(s, gateway, settings.model_line_full_source))
                    .filter(|s| !s.is_empty())
                {
                    out.push((part, src));
                }
            }
            _ => {}
        }
    }
    if out.is_empty() && !model.trim().is_empty() {
        out.push((ModelLinePart::Model, model.trim().to_string()));
    }
    out
}

/// 按 [`ChatSettings`] 格式化模型按钮显示行（同时用于工作台 Composer）。
pub fn format_model_line(
    model: &str,
    effort: Option<&str>,
    source: Option<&str>,
    gateway: Option<&str>,
    settings: &ChatSettings,
) -> String {
    let tokens = model_line_tokens(model, effort, source, gateway, settings);
    let mut out = String::new();
    for (idx, (part, text)) in tokens.iter().enumerate() {
        if idx > 0 {
            if *part == ModelLinePart::Source || tokens[idx - 1].0 == ModelLinePart::Source {
                out.push_str(" · ");
            } else {
                out.push(' ');
            }
        }
        out.push_str(text);
    }
    out
}

/// 格式化底栏「上下文用量」指示器（例如 `12.4k` 或 `840`）。
pub fn format_context_indicator(usage: &TurnUsage) -> Option<String> {
    let total = usage.input_tokens.saturating_add(usage.output_tokens);
    if total == 0 {
        return None;
    }
    Some(format!("上下文 {}", compact_tokens(total)))
}

/// 格式化底栏「缓存命中率」指示器（例如 `缓存 78%`）。
pub fn format_cache_hit_indicator(usage: &TurnUsage) -> Option<String> {
    let denom = usage.input_tokens.saturating_add(usage.cache_read_tokens);
    if denom == 0 || usage.cache_read_tokens == 0 {
        return None;
    }
    let pct = (usage.cache_read_tokens as f64 / denom as f64 * 100.0).round() as u32;
    Some(format!("缓存 {pct}%"))
}

fn compact_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.0}k", n as f64 / 1_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// 替换会话标题命名约束里的日期占位符。
pub fn apply_date_placeholders(template: &str, y: i32, m: u32, d: u32) -> String {
    let yyyy = format!("{y:04}");
    let mm = format!("{m:02}");
    let dd = format!("{d:02}");
    template
        .replace("{{YYYY-MM-DD}}", &format!("{yyyy}-{mm}-{dd}"))
        .replace("{{YYYYMMDD}}", &format!("{yyyy}{mm}{dd}"))
        .replace("{{MMDD}}", &format!("{mm}{dd}"))
        .replace("{{YYYY}}", &yyyy)
        .replace("{{MM}}", &mm)
        .replace("{{DD}}", &dd)
}

/// 判断标题是否是未命名占位符（只有占位符才会被自动命名覆盖，不覆盖用户手动重命名）。
pub fn is_placeholder_session_title(title: &str) -> bool {
    let t = title.trim();
    t.is_empty()
        || matches!(
            t,
            "新对话" | "新建会话" | "新会话" | "未命名会话" | "New Chat" | "New Session"
        )
}

/// 本地确定性生成新会话标题（遵循日期占位符与常见英文术语本地化规则）。
pub fn derive_session_title(
    prompt: &str,
    constraints: &str,
    localize_en: bool,
    now_ymd: (i32, u32, u32),
) -> Option<String> {
    let first_line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let cleaned = first_line
        .trim_start_matches(['#', '>', '-', '*', ' '])
        .trim_matches(['"', '\'', '“', '”', '「', '」', '`'])
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    let title = if localize_en && looks_mostly_ascii_english(cleaned) {
        localize_english_title(cleaned)
    } else {
        cleaned.to_string()
    };
    let expanded_constraints =
        apply_date_placeholders(constraints.trim(), now_ymd.0, now_ymd.1, now_ymd.2);
    // 若约束本身包含日期（如 `{{YYYY-MM-DD}}` 展开后），将其前缀到简短标题前，保持简洁可读。
    let date_prefix = extract_date_prefix(&expanded_constraints);
    let max_len = if expanded_constraints.contains("12") {
        12
    } else {
        24
    };
    let body = truncate_chars(&title, max_len);
    Some(match date_prefix {
        Some(prefix) => format!("{prefix} {body}"),
        None => body,
    })
}

fn extract_date_prefix(constraints: &str) -> Option<String> {
    for token in
        constraints.split(|c: char| c.is_whitespace() || matches!(c, '，' | ',' | '；' | ';'))
    {
        let t = token.trim();
        let is_date = (t.len() == 10
            && t.as_bytes().get(4) == Some(&b'-')
            && t.as_bytes().get(7) == Some(&b'-'))
            || (t.len() == 8 && t.bytes().all(|b| b.is_ascii_digit()))
            || (t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()));
        if is_date {
            return Some(t.to_string());
        }
    }
    None
}

/// 判断文本是否以英文 ASCII 字母为主（用于思考翻译和上游英文标题本地化）。
pub fn looks_mostly_ascii_english(text: &str) -> bool {
    let mut ascii_alpha = 0usize;
    let mut cjk = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            ascii_alpha += 1;
        } else if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            cjk += 1;
        }
    }
    ascii_alpha >= 8 && ascii_alpha > cjk.saturating_mul(3)
}

/// 对上游英文标题做轻量中文化（不依赖网络，保留技术词）。
pub fn localize_english_title(title: &str) -> String {
    let rules = [
        ("fix ", "修复 "),
        ("add ", "新增 "),
        ("update ", "更新 "),
        ("refactor ", "重构 "),
        ("implement ", "实现 "),
        ("debug ", "排查 "),
        ("optimize ", "优化 "),
        ("explain ", "解释 "),
        ("review ", "审查 "),
        ("build ", "构建 "),
    ];
    let lower = title.to_ascii_lowercase();
    for (en, zh) in rules {
        if lower.starts_with(en) {
            return format!("{zh}{}", title[en.len()..].trim());
        }
    }
    title.to_string()
}

/// 大纲消息精简摘要（跳过代码块，提取首条关键语句并裁剪到 28 字）。
pub fn derive_outline_summary(text: &str) -> Option<String> {
    let mut in_fence = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches(['#', '>', '-', '*', '+', ' '])
            .trim_matches(['*', '_', '`'])
            .trim();
        if cleaned.is_empty() {
            continue;
        }
        let first_sentence = cleaned
            .split(['。', '！', '？', '；', '\n'])
            .next()
            .unwrap_or(cleaned)
            .trim();
        if !first_sentence.is_empty() {
            return Some(truncate_chars(first_sentence, 28));
        }
    }
    None
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_quota_only_for_active_agent_or_model_vendor() {
        let quotas = vec![
            QuotaChipSummary {
                card_id: "codex".to_string(),
                card_title: "Codex".to_string(),
                window_label: "7 天".to_string(),
                used_percent: 21.0,
            },
            QuotaChipSummary {
                card_id: "opencode:deepseek".to_string(),
                card_title: "DeepSeek".to_string(),
                window_label: "余额".to_string(),
                used_percent: 35.0,
            },
        ];
        // Pi 使用 magpie/Unknown 模型：不得错显示 Codex 额度。
        assert_eq!(
            match_quota_for_session(&quotas, "pi", Some("magpie/foo"), "Foo"),
            None
        );
        // Codex 会话正确匹配 Codex 额度。
        assert_eq!(
            match_quota_for_session(&quotas, "codex", Some("gpt-5-codex"), "Codex"),
            Some(("Codex 7 天".to_string(), 21.0))
        );
        // Pi 切到 DeepSeek 模型时匹配 DeepSeek。
        assert_eq!(
            match_quota_for_session(&quotas, "pi", Some("magpie/deepseek-v4"), "DeepSeek V4"),
            Some(("DeepSeek 余额".to_string(), 35.0))
        );
    }

    #[test]
    fn formats_model_line_and_source_variants() {
        let mut s = ChatSettings::default();
        assert_eq!(
            format_model_line(
                "Sonnet 5.5",
                Some("高"),
                Some("Anthropic"),
                Some("OpenRouter"),
                &s
            ),
            "Sonnet 5.5 高 · Anthropic"
        );
        s.model_line_full_source = true;
        assert_eq!(
            format_model_line(
                "Sonnet 5.5",
                Some("高"),
                Some("Anthropic"),
                Some("OpenRouter"),
                &s
            ),
            "Sonnet 5.5 高 · OpenRouter · Anthropic"
        );
        s.model_line_show_effort = false;
        assert_eq!(
            format_model_line(
                "Sonnet 5.5",
                Some("高"),
                Some("Anthropic"),
                Some("OpenRouter"),
                &s
            ),
            "Sonnet 5.5 · OpenRouter · Anthropic"
        );
        s.model_line_show_source = false;
        assert_eq!(
            format_model_line(
                "Sonnet 5.5",
                Some("高"),
                Some("Anthropic"),
                Some("OpenRouter"),
                &s
            ),
            "Sonnet 5.5"
        );
    }

    #[test]
    fn formats_context_and_cache_indicators() {
        let usage = TurnUsage {
            input_tokens: 2000,
            output_tokens: 500,
            cache_read_tokens: 6000,
            cache_write_tokens: 0,
        };
        assert_eq!(
            format_context_indicator(&usage).as_deref(),
            Some("上下文 2.5k")
        );
        assert_eq!(
            format_cache_hit_indicator(&usage).as_deref(),
            Some("缓存 75%")
        );
    }

    #[test]
    fn derives_session_title_with_date_placeholders_and_localization() {
        assert_eq!(
            derive_session_title(
                "Fix sidebar resize lag in workbench",
                "{{YYYY-MM-DD}} 简短中文",
                true,
                (2027, 1, 2)
            )
            .as_deref(),
            Some("2027-01-02 修复 sidebar resize lag i…")
        );
        assert_eq!(
            derive_session_title("帮我检查设置页布局对齐", "12 字以内", true, (2027, 1, 2))
                .as_deref(),
            Some("帮我检查设置页布局对齐")
        );
        assert!(is_placeholder_session_title("新对话"));
        assert!(!is_placeholder_session_title("重构设置页"));
    }

    #[test]
    fn derives_concise_outline_summary_skipping_code() {
        let md = "```rust\nfn main() {}\n```\n## 结论\n已完成全部设置项对齐。后续补充单测。";
        assert_eq!(derive_outline_summary(md).as_deref(), Some("结论"));
        let md2 = "已完成全部设置项对齐。后续补充单测。";
        assert_eq!(
            derive_outline_summary(md2).as_deref(),
            Some("已完成全部设置项对齐")
        );
    }
}
