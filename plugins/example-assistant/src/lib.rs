//! 示范插件 2：跨插件联动助手（纯 Rust → `wasm32-unknown-unknown`）。
//!
//! 它自己不碰文件系统，全部能力都来自**能力总线**：
//!
//! 1. 每次渲染都调 `host:bus` 的 `list_capabilities`，动态发现「谁能做什么」；
//! 2. 用户点「搜索文档」时，按 `method = "notes.search"` 从发现结果里取出目标
//!    插件 id 再 `invoke` —— 全程没有硬编码 `melody.notes` 这个 id；
//! 3. 「保存为文档」走 `notes.create`，把模型名 / 默认前缀等设置拼进标题。
//!
//! 这条链路同时验证了四件事：独立 Icon Rail 入口、统一设置中心、跨插件调用、
//! 声明式 UI（含自治的画布）。

#![deny(unsafe_code)]

use melody_plugin_sdk::{
    export_plugin, host, ui, CapabilityError, ColorToken, Context, DrawCmd, ListItem, Plugin,
    Point, UiEvent, ViewNode,
};

/// 画布尺寸。
const CANVAS_WIDTH: f32 = 360.0;
const CANVAS_HEIGHT: f32 = 96.0;
/// 结果列表最多展示多少条。
const MAX_RESULT_ROWS: usize = 8;
/// 画布柱状图最多画多少根柱子。
const MAX_BARS: usize = 5;
/// 得分上限（`notes.search` 约定：文件名命中 3 分、正文命中 1 分）。
const MAX_SCORE: f32 = 3.0;

/// 一条搜索结果（只保留界面需要的字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct HitRow {
    name: String,
    snippet: String,
    score: u8,
}

/// 界面上的操作反馈。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    text: String,
    ok: bool,
}

impl Status {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ok: true,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ok: false,
        }
    }
}

/// 插件状态。
#[derive(Debug, Clone, Default)]
struct AssistantPlugin {
    query: String,
    hits: Vec<HitRow>,
    status: Option<Status>,
}

// ---------------------------------------------------------------------------
// 能力发现与调用
// ---------------------------------------------------------------------------

/// 从总线发现的能力里挑出指定方法，并确认调用方在 `bus_invoke` 白名单内。
fn find_tool(method: &str) -> Result<host::bus::Capability, CapabilityError> {
    let capabilities = host::bus::list_capabilities().map_err(|error| {
        CapabilityError::new(error.code(), format!("无法发现工具：{}", error.message()))
    })?;
    let found = capabilities
        .into_iter()
        .find(|capability| capability.method == method)
        .ok_or_else(|| {
            CapabilityError::new(
                "tool_not_found",
                format!("能力总线上没有 `{method}`，请确认文档库插件已启用"),
            )
        })?;
    if !found.allowed {
        return Err(CapabilityError::new(
            "tool_not_allowed",
            format!(
                "调用 `{}` 未获得授权，请在插件清单的 bus_invoke 里声明",
                found.qualified_name
            ),
        ));
    }
    Ok(found)
}

fn parse_hits(value: &serde_json::Value) -> Vec<HitRow> {
    value
        .get("hits")
        .and_then(serde_json::Value::as_array)
        .map(|hits| {
            hits.iter()
                .filter_map(|hit| {
                    Some(HitRow {
                        name: hit.get("name")?.as_str()?.to_string(),
                        snippet: hit
                            .get("snippet")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        score: hit
                            .get("score")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or(1) as u8,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl AssistantPlugin {
    fn run_search(&mut self, context: &Context) {
        let query = self.query.trim().to_string();
        if query.is_empty() {
            self.status = Some(Status::error("先输入一个关键词"));
            return;
        }
        let tool = match find_tool("notes.search") {
            Ok(tool) => tool,
            Err(error) => {
                self.status = Some(Status::error(error.message().to_string()));
                return;
            }
        };
        match host::bus::invoke(
            &tool.plugin_id,
            "notes.search",
            &serde_json::json!({ "query": query }),
        ) {
            Ok(value) => {
                self.hits = parse_hits(&value);
                self.status = Some(Status::ok(format!(
                    "{} 篇命中（{} · {}）",
                    self.hits.len(),
                    tool.plugin_name,
                    context.setting_text("model")
                )));
            }
            Err(error) => {
                self.hits.clear();
                self.status = Some(Status::error(format!(
                    "调用 {} 失败：{}",
                    tool.plugin_id,
                    error.message()
                )));
            }
        }
    }

    /// 通过总线创建文档；返回给调用方的结果就是文档库插件的原始响应。
    fn run_create(&mut self, title: &str) -> Result<serde_json::Value, CapabilityError> {
        let tool = find_tool("notes.create")?;
        host::bus::invoke(
            &tool.plugin_id,
            "notes.create",
            &serde_json::json!({ "title": title }),
        )
        .map_err(|error| CapabilityError::new(error.code(), error.message().to_string()))
    }

    fn compose_title(&self, context: &Context) -> String {
        let prefix = context.setting_text("prefix");
        let prefix = if prefix.trim().is_empty() {
            "AI 笔记".to_string()
        } else {
            prefix.trim().to_string()
        };
        let topic = if self.query.trim().is_empty() {
            "新文档"
        } else {
            self.query.trim()
        };
        format!("{prefix} · {topic}")
    }

    fn save_document(&mut self, context: &Context) {
        let title = self.compose_title(context);
        match self.run_create(&title) {
            Ok(value) => {
                let name = value
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                // 立刻用同一条总线回查，证明「写进去的东西读得出来」。
                self.query = name.trim_end_matches(".md").to_string();
                self.run_search(context);
                self.status = Some(Status::ok(format!(
                    "已联动创建 {name}，回查命中 {} 篇",
                    self.hits.len()
                )));
            }
            Err(error) => self.status = Some(Status::error(error.message().to_string())),
        }
    }
}

// ---------------------------------------------------------------------------
// 视图
// ---------------------------------------------------------------------------

fn tools_view(capabilities: &[host::bus::Capability]) -> ViewNode {
    if capabilities.is_empty() {
        return ui::empty(
            "还没有可用的工具",
            Some("启用「本地文档库」插件后，这里会自动出现它的能力"),
        );
    }
    let items: Vec<ListItem> = capabilities
        .iter()
        .map(|capability| {
            let subtitle = if capability.allowed {
                Some(capability.title.clone())
            } else {
                Some(format!("{}（未授权）", capability.title))
            };
            ui::item(
                capability.qualified_name.clone(),
                format!("{} · {}", capability.plugin_name, capability.method),
                subtitle.as_deref(),
                Some("wrench"),
            )
        })
        .collect();
    ui::list("assistant.tools", items)
}

fn results_view(hits: &[HitRow]) -> ViewNode {
    if hits.is_empty() {
        return ui::empty("还没有结果", Some("输入关键词后点「搜索文档」"));
    }
    // 节点 id 只能是 ASCII（协议校验），文件名可能含中文与空格，因此用序号做 id。
    let items: Vec<ListItem> = hits
        .iter()
        .take(MAX_RESULT_ROWS)
        .enumerate()
        .map(|(index, hit)| {
            let subtitle = if hit.snippet.is_empty() {
                Some("文件名命中".to_string())
            } else {
                Some(hit.snippet.clone())
            };
            ui::item(
                format!("hit-{index}"),
                hit.name.clone(),
                subtitle.as_deref(),
                Some("file-text"),
            )
        })
        .collect();
    ui::list("assistant.hits", items)
}

/// 命中强度柱状图（`ViewNode::Canvas`）：柱子高度 = `notes.search` 的得分。
fn score_canvas(hits: &[HitRow]) -> ViewNode {
    let bars: Vec<&HitRow> = hits.iter().take(MAX_BARS).collect();
    if bars.is_empty() {
        return ui::canvas("assistant.chart", CANVAS_WIDTH, CANVAS_HEIGHT, Vec::new());
    }
    let slot = CANVAS_WIDTH / bars.len() as f32;
    let bar_width = (slot - 16.0).clamp(18.0, 56.0);
    let mut commands = Vec::new();
    for (index, hit) in bars.iter().enumerate() {
        let ratio = (hit.score as f32 / MAX_SCORE).clamp(0.15, 1.0);
        // 预留顶部 24pt 给得分标签、底部 20pt 给文件名标签，坐标永远落在画布内。
        let height = (CANVAS_HEIGHT - 44.0) * ratio;
        let x = slot * index as f32 + (slot - bar_width) / 2.0;
        let y = CANVAS_HEIGHT - 20.0 - height;
        commands.push(DrawCmd::Rect {
            x,
            y,
            width: bar_width,
            height,
            fill: Some(ColorToken::Primary),
            stroke: None,
            corner_radius: 4.0,
            hit_id: Some(format!("assistant.bar.{index}")),
        });
        commands.push(DrawCmd::Text {
            position: Point {
                x,
                y: (y - 14.0).max(1.0),
            },
            text: hit.score.to_string(),
            color: ColorToken::Muted,
            size: 10.0,
            hit_id: None,
        });
        commands.push(DrawCmd::Text {
            position: Point {
                x,
                y: CANVAS_HEIGHT - 16.0,
            },
            text: hit.name.chars().take(8).collect(),
            color: ColorToken::Muted,
            size: 10.0,
            hit_id: None,
        });
    }
    ui::canvas("assistant.chart", CANVAS_WIDTH, CANVAS_HEIGHT, commands)
}

impl AssistantPlugin {
    fn render_body(&mut self, context: &Context) -> ViewNode {
        let capabilities = host::bus::list_capabilities().unwrap_or_default();
        let model = {
            let model = context.setting_text("model");
            if model.trim().is_empty() {
                "未设置模型".to_string()
            } else {
                model
            }
        };
        let key_badge = if context.setting_text("api_key").trim().is_empty() {
            ui::badge("未配置 API Key", ColorToken::Warning)
        } else {
            ui::badge("已配置 API Key", ColorToken::Success)
        };

        let mut children = vec![
            ui::hstack(vec![
                ui::heading("联动助手"),
                ui::badge(
                    format!("{} 个工具", capabilities.len()),
                    ColorToken::Primary,
                ),
            ]),
            ui::hstack(vec![
                ui::muted(format!("模型：{model}")),
                key_badge,
                ui::muted("发现自：host:bus"),
            ]),
            ui::input(
                "assistant.query",
                self.query.clone(),
                Some("主题"),
                Some("要搜索或新建的文档主题"),
            ),
            ui::hstack(vec![
                ui::primary_button("assistant.search", "搜索文档"),
                ui::button("assistant.create", "保存为文档"),
            ]),
        ];

        if let Some(status) = &self.status {
            children.push(if status.ok {
                ui::badge(status.text.clone(), ColorToken::Success)
            } else {
                ui::error_text(status.text.clone())
            });
        }

        children.push(ui::card("工具发现", tools_view(&capabilities)));
        children.push(ui::card("结果", results_view(&self.hits)));
        children.push(ui::card(
            "命中强度",
            ui::vstack_tight(vec![
                score_canvas(&self.hits),
                ui::muted("柱高 = notes.search 返回的 score（文件名命中 3，正文命中 1）"),
            ]),
        ));
        ui::vstack(children)
    }
}

// ---------------------------------------------------------------------------
// Plugin 实现
// ---------------------------------------------------------------------------

impl Plugin for AssistantPlugin {
    fn render(&mut self, context: &Context) -> ViewNode {
        self.render_body(context)
    }

    fn dispatch(&mut self, context: &Context, event: &UiEvent) -> Option<ViewNode> {
        match event {
            UiEvent::InputChanged { id, value } if id == "assistant.query" => {
                self.query = value.clone();
            }
            UiEvent::ButtonClick { id } if id == "assistant.search" => self.run_search(context),
            UiEvent::ButtonClick { id } if id == "assistant.create" => {
                self.save_document(context);
            }
            _ => {}
        }
        Some(self.render_body(context))
    }

    fn on_settings_changed(&mut self, context: &Context) -> Option<ViewNode> {
        Some(self.render_body(context))
    }

    fn invoke(
        &mut self,
        _context: &Context,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, CapabilityError> {
        use serde_json::json;
        match method {
            "assistant.tools" => {
                let capabilities = host::bus::list_capabilities().map_err(|error| {
                    CapabilityError::new(error.code(), error.message().to_string())
                })?;
                Ok(json!({
                    "tools": capabilities
                        .iter()
                        .map(|capability| json!({
                            "plugin_id": capability.plugin_id,
                            "method": capability.method,
                            "qualified_name": capability.qualified_name,
                            "allowed": capability.allowed,
                        }))
                        .collect::<Vec<_>>(),
                }))
            }
            "assistant.compose" => {
                let title = params
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        CapabilityError::bad_params("assistant.compose 需要参数 {\"title\": \"…\"}")
                    })?;
                let created = self.run_create(title)?;
                Ok(json!({ "title": title, "created": created }))
            }
            other => Err(CapabilityError::unknown_method(other)),
        }
    }
}

export_plugin!(AssistantPlugin);

#[cfg(test)]
mod tests {
    use super::{parse_hits, AssistantPlugin};

    #[test]
    fn hits_are_parsed_defensively() {
        let value = serde_json::json!({
            "hits": [
                { "name": "a.md", "snippet": "正文命中", "score": 3 },
                { "name": "b.md" },
                { "snippet": "没有名字会被丢弃" }
            ]
        });
        let hits = parse_hits(&value);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "a.md");
        assert_eq!(hits[0].score, 3);
        assert_eq!(hits[1].name, "b.md");
        assert_eq!(hits[1].snippet, "");
        assert_eq!(hits[1].score, 1);
        // 非对象 / 缺字段一律降级为空列表。
        assert!(parse_hits(&serde_json::Value::Null).is_empty());
        assert!(parse_hits(&serde_json::json!({ "hits": "nope" })).is_empty());
    }

    #[test]
    fn state_starts_empty() {
        let plugin = AssistantPlugin::default();
        assert!(plugin.hits.is_empty());
        assert_eq!(plugin.query, "");
        assert!(plugin.status.is_none());
    }
}
