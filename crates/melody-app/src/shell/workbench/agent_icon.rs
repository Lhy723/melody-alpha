//! 各 Agent 的品牌图标。
//!
//! GPUI 的 SVG 渲染只取 alpha 形状再整体染色，所以这组图标天然是单色的；
//! 少数只有官方 PNG favicon 的（Roo / Grok / Command Code / Crush）保留原色。
//! 目录里没有图的 Agent（Goose / ZCode / Hermes）退化成首字母色块，
//! 至少每个 Agent 可区分，不会再是一排相同的机器人。

use gpui_kit::*;

/// 一个 Agent 的图标来源。
struct BrandIcon {
    /// `assets/icons/agents/` 下的文件名（含扩展名）。
    file: &'static str,
    /// 品牌色；SVG 用它染色，PNG 忽略。
    tint: u32,
}

fn brand_icon(agent_id: &str) -> Option<BrandIcon> {
    let (file, tint) = match agent_id {
        "claude-code" => ("claude-code.svg", 0xd97757),
        "codex" => ("codex.svg", 0xe8e8e8),
        "gemini" => ("gemini.svg", 0x4c8df6),
        "opencode" => ("opencode.svg", 0xe8e8e8),
        "cursor" => ("cursor.svg", 0xe8e8e8),
        "cline" => ("cline.svg", 0x5b8cff),
        "kiro" => ("kiro.svg", 0x9a6bff),
        "qwen" => ("qwen.svg", 0x6c5ce7),
        "amp" => ("amp.svg", 0xe8e8e8),
        "droid" => ("droid.svg", 0xe8e8e8),
        "copilot" => ("copilot.svg", 0xe8e8e8),
        "kimi" => ("kimi.svg", 0xe8e8e8),
        "minimax" => ("minimax.svg", 0xff6b6b),
        "pi" => ("pi.svg", 0x7aa2f7),
        "qoder" => ("qoder.svg", 0xe8e8e8),
        "antigravity" => ("antigravity.svg", 0x8ab4f8),
        "trae" => ("trae.svg", 0xe8e8e8),
        "openclaw" => ("openclaw.svg", 0xff7a59),
        "deepseek-harness" => ("deepseek-harness.svg", 0x5b8cff),
        "roo" => ("roo.png", 0),
        "grok" => ("grok.png", 0),
        "command-code" => ("command-code.png", 0),
        "crush" => ("crush.png", 0),
        _ => return None,
    };
    Some(BrandIcon { file, tint })
}

/// 渲染某个 Agent 的图标。
pub fn agent_icon(agent_id: &str, size: Pixels) -> AnyElement {
    render_agent_icon(agent_id, size, None)
}

/// 按模型 id 与展示名识别上游厂商，映射到已内嵌的品牌图标 id（对齐 Kettu `model-vendor.ts` 顺序）。
/// DeepSeek 放在 OpenAI / Codex 之前，因为路由名可能以 Codex 结尾。
pub fn model_brand_id(model_id: Option<&str>, model_name: &str) -> Option<&'static str> {
    let id_lower = model_id.unwrap_or_default().to_ascii_lowercase();
    let name_lower = model_name.to_ascii_lowercase();
    let matches_any = |predicate: &dyn Fn(&str) -> bool| -> bool {
        (!id_lower.is_empty() && predicate(&id_lower)) || predicate(&name_lower)
    };

    if matches_any(&|s| {
        s.contains("claude")
            || s.contains("anthropic")
            || contains_word(s, "opus")
            || contains_word(s, "sonnet")
            || contains_word(s, "haiku")
    }) {
        return Some("claude-code");
    }
    if matches_any(&|s| s.contains("deepseek")) {
        return Some("deepseek-harness");
    }
    if matches_any(&|s| s.contains("gemini") || s.contains("gemma") || s.contains("google/")) {
        return Some("gemini");
    }
    if matches_any(&|s| s.contains("kimi") || s.contains("moonshot")) {
        return Some("kimi");
    }
    if matches_any(&|s| s.contains("grok") || s.contains("xai/") || s.contains("x-ai/")) {
        return Some("grok");
    }
    if matches_any(&|s| s.contains("minimax")) {
        return Some("minimax");
    }
    if matches_any(&|s| s.contains("qwen")) {
        return Some("qwen");
    }
    if matches_any(&|s| {
        s.contains("gpt")
            || s.contains("openai")
            || s.contains("codex")
            || contains_word(s, "o1")
            || contains_word(s, "o3")
            || contains_word(s, "o4")
    }) {
        return Some("codex");
    }
    None
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(needle) {
        let pos = start + offset;
        let end = pos + needle.len();
        let left_ok = haystack[..pos]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric());
        let right_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        start = pos + needle.len();
    }
    false
}

/// 渲染模型图标：优先匹配模型厂商品牌图标（如 DeepSeek / Claude / GPT / Gemini），
/// 否则退回当前 Agent 的主题适配图标。
pub fn model_icon_for_theme(
    model_id: Option<&str>,
    model_name: &str,
    agent_id: &str,
    size: Pixels,
    mono_foreground: Hsla,
) -> AnyElement {
    let target = model_brand_id(model_id, model_name).unwrap_or(agent_id);
    agent_icon_for_theme(target, size, mono_foreground)
}

/// 按主题前景色渲染 Agent 图标：单色浅灰品牌标（如 OpenCode / Codex）在浅色主题下改用前景色，
/// 避免在白底上几乎不可见；彩色品牌标、PNG 与首字母色块保持原样。
pub fn agent_icon_for_theme(agent_id: &str, size: Pixels, mono_foreground: Hsla) -> AnyElement {
    render_agent_icon(agent_id, size, Some(mono_foreground))
}

fn render_agent_icon(agent_id: &str, size: Pixels, mono_foreground: Option<Hsla>) -> AnyElement {
    match brand_icon(agent_id) {
        Some(icon) => {
            let path = SharedString::from(format!("icons/agents/{}", icon.file));
            if icon.file.ends_with(".png") {
                img(path)
                    .size(size)
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else {
                let color = if icon.tint == 0xe8e8e8 {
                    mono_foreground.unwrap_or_else(|| rgb(icon.tint).into())
                } else {
                    rgb(icon.tint).into()
                };
                svg()
                    .path(path)
                    .size(size)
                    .text_color(color)
                    .into_any_element()
            }
        }
        None => monogram(agent_id, size),
    }
}

/// 无品牌图的 Agent：首字母 + 确定性色相，保证同一 Agent 每次颜色一致。
fn monogram(agent_id: &str, size: Pixels) -> AnyElement {
    let initial = agent_id
        .chars()
        .find(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string());
    let hue = agent_id.bytes().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    // 只取色相：饱和度和亮度写死，深浅主题下都能看清。
    let color = hsla((hue % 360) as f32, 0.55, 0.62, 1.0);
    div()
        .size(size)
        .flex()
        .items_center()
        .justify_center()
        .rounded(size * 0.28)
        .bg(color.alpha(0.18))
        .text_color(color)
        .text_size(size * 0.52)
        .font_weight(FontWeight::SEMIBOLD)
        .child(initial)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::{brand_icon, model_brand_id};
    use crate::assets::AppAssets;
    use gpui_kit::AssetSource as _;

    #[test]
    fn model_brand_id_matches_vendors_before_openai_fallback() {
        assert_eq!(
            model_brand_id(
                Some("magpie/opencode-go/deepseek-v4.1-flash"),
                "magpie / DeepSeek V4.1 Flash · OpenCode Go"
            ),
            Some("deepseek-harness")
        );
        assert_eq!(
            model_brand_id(Some("deepseek/deepseek-codex"), "DeepSeek Codex"),
            Some("deepseek-harness")
        );
        assert_eq!(
            model_brand_id(Some("anthropic/claude-opus-4-6"), "Opus 4.6"),
            Some("claude-code")
        );
        assert_eq!(model_brand_id(Some("openai/gpt-5"), "GPT-5"), Some("codex"));
        assert_eq!(model_brand_id(Some("o3-mini"), "o3-mini"), Some("codex"));
        assert_eq!(
            model_brand_id(Some("google/gemini-2.5-pro"), "Gemini 2.5 Pro"),
            Some("gemini")
        );
        assert_eq!(
            model_brand_id(Some("moonshot/kimi-k2"), "Kimi K2"),
            Some("kimi")
        );
        assert_eq!(
            model_brand_id(Some("qwen/qwen3-coder"), "Qwen3 Coder"),
            Some("qwen")
        );
        assert_eq!(model_brand_id(Some("xai/grok-3"), "Grok 3"), Some("grok"));
        assert_eq!(
            model_brand_id(Some("minimax/m1"), "MiniMax M1"),
            Some("minimax")
        );
        assert_eq!(model_brand_id(None, "默认模型"), None);
    }

    /// 预设里的每个 Agent 都必须能解析到内嵌资源；漏一个就画不出图标。
    #[test]
    fn every_brand_icon_is_embedded() {
        let ids = [
            "claude-code",
            "codex",
            "gemini",
            "opencode",
            "cursor",
            "cline",
            "kiro",
            "qwen",
            "amp",
            "droid",
            "copilot",
            "kimi",
            "minimax",
            "pi",
            "qoder",
            "antigravity",
            "trae",
            "openclaw",
            "deepseek-harness",
            "roo",
            "grok",
            "command-code",
            "crush",
        ];
        for id in ids {
            let icon = brand_icon(id).expect(id);
            let path = format!("icons/agents/{}", icon.file);
            let bytes = AppAssets.load(&path).expect("load").expect(&path);
            assert!(!bytes.is_empty(), "{path} 为空");
        }
    }
}
