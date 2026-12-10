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
    match brand_icon(agent_id) {
        Some(icon) => {
            let path = SharedString::from(format!("icons/agents/{}", icon.file));
            if icon.file.ends_with(".png") {
                img(path)
                    .size(size)
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else {
                svg()
                    .path(path)
                    .size(size)
                    .text_color(rgb(icon.tint))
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

    use super::brand_icon;
    use crate::assets::AppAssets;
    use gpui_kit::AssetSource as _;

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
