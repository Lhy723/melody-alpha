//! 应用自有资源：目前只有各 Agent 的品牌图标。
//!
//! `gpui_kit::assets::AllAssets` 只带 Lucide 图标集，品牌图不能写进那边；
//! 这里把它包一层，`icons/agents/*` 走本 crate 内嵌的字节，其余路径继续交给
//! kit 的资源源。`svg()` / `img()` 在渲染时同一个 `AssetSource` 解析路径，
//! 所以不必区分元素类型。

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

/// 代理所有资源读取：Agent 品牌图优先，其余回落到 kit 的 Lucide 资源。
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = agent_asset(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::AllAssets.list(path)
    }
}

/// 品牌图清单。文件名就是 Agent id，新增 Agent 时成对加一行即可。
fn agent_asset(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "icons/agents/amp.svg" => include_bytes!("../assets/icons/agents/amp.svg"),
        "icons/agents/antigravity.svg" => {
            include_bytes!("../assets/icons/agents/antigravity.svg")
        }
        "icons/agents/claude-code.svg" => {
            include_bytes!("../assets/icons/agents/claude-code.svg")
        }
        "icons/agents/cline.svg" => include_bytes!("../assets/icons/agents/cline.svg"),
        "icons/agents/codex.svg" => include_bytes!("../assets/icons/agents/codex.svg"),
        "icons/agents/command-code.png" => {
            include_bytes!("../assets/icons/agents/command-code.png")
        }
        "icons/agents/copilot.svg" => include_bytes!("../assets/icons/agents/copilot.svg"),
        "icons/agents/crush.png" => include_bytes!("../assets/icons/agents/crush.png"),
        "icons/agents/cursor.svg" => include_bytes!("../assets/icons/agents/cursor.svg"),
        "icons/agents/deepseek-harness.svg" => {
            include_bytes!("../assets/icons/agents/deepseek-harness.svg")
        }
        "icons/agents/droid.svg" => include_bytes!("../assets/icons/agents/droid.svg"),
        "icons/agents/gemini.svg" => include_bytes!("../assets/icons/agents/gemini.svg"),
        "icons/agents/grok.png" => include_bytes!("../assets/icons/agents/grok.png"),
        "icons/agents/kimi.svg" => include_bytes!("../assets/icons/agents/kimi.svg"),
        "icons/agents/kiro.svg" => include_bytes!("../assets/icons/agents/kiro.svg"),
        "icons/agents/minimax.svg" => include_bytes!("../assets/icons/agents/minimax.svg"),
        "icons/agents/openclaw.svg" => include_bytes!("../assets/icons/agents/openclaw.svg"),
        "icons/agents/opencode.svg" => include_bytes!("../assets/icons/agents/opencode.svg"),
        "icons/agents/pi.svg" => include_bytes!("../assets/icons/agents/pi.svg"),
        "icons/agents/qoder.svg" => include_bytes!("../assets/icons/agents/qoder.svg"),
        "icons/agents/qwen.svg" => include_bytes!("../assets/icons/agents/qwen.svg"),
        "icons/agents/roo.png" => include_bytes!("../assets/icons/agents/roo.png"),
        "icons/agents/trae.svg" => include_bytes!("../assets/icons/agents/trae.svg"),
        _ => return None,
    })
}
