//! 插件子窗口 / 独立浮窗协议（`open_window` / `update_window` / `close_window`）。
//!
//! 插件可以让宿主为它开一个**真正独立的原生窗口**（不是面板、不是模态框），
//! 窗口内容仍是同一棵 [`ViewNode`] 树；窗口内的交互事件派发时带上 `window_id`
//! 上下文，主窗口为 `None`。
//!
//! 这一层只放**纯数据**：请求结构与校验规则。帧的收发在
//! `melody-plugin-host::sidecar_backend`，真正的 GPUI 窗口在 `melody-app`。
//! 把校验放在这里是为了让「窗口 id 规则、数量上限、尺寸裁剪」可以被宿主与
//! 插件共用同一套断言，而不是两边各写一遍。

use serde::{Deserialize, Serialize};

use crate::{
    patch::ViewPatchOp,
    view::{is_valid_node_id, ViewError, ViewNode},
};

/// 单个插件允许同时存在的子窗口数量上限。
///
/// 8 个足够覆盖「多个笔记窗口 / 一个浮窗工具条 + 一个预览」这类真实用法；
/// 再往上用户自己也管不过来，而每个窗口都是一个真实的原生窗口（GPU surface
/// + 事件循环订阅），无上限等于给插件一条耗尽宿主资源的路径。
pub const MAX_PLUGIN_WINDOWS: usize = 8;
/// 子窗口标题长度上限（字符数）。
pub const MAX_WINDOW_TITLE_LEN: usize = 128;
/// 子窗口宽度下限（逻辑像素）。
pub const MIN_WINDOW_WIDTH: f32 = 240.0;
/// 子窗口高度下限（逻辑像素）。
pub const MIN_WINDOW_HEIGHT: f32 = 160.0;
/// 子窗口宽度上限（逻辑像素）。
pub const MAX_WINDOW_WIDTH: f32 = 3840.0;
/// 子窗口高度上限（逻辑像素）。
pub const MAX_WINDOW_HEIGHT: f32 = 2160.0;
/// 未指定尺寸时的默认宽度。
pub const DEFAULT_WINDOW_WIDTH: f32 = 720.0;
/// 未指定尺寸时的默认高度。
pub const DEFAULT_WINDOW_HEIGHT: f32 = 480.0;

/// `open_window` 请求（插件 → 宿主）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowSpec {
    /// 子窗口 id（与节点 id 同一套规则，插件内唯一）。
    pub window_id: String,
    /// 窗口标题。
    #[serde(default)]
    pub title: String,
    /// 宽度（逻辑像素，`None` 用默认值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// 高度（逻辑像素，`None` 用默认值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    /// 是否为置顶浮窗（`true` 用 `WindowKind::Floating`）。
    #[serde(default)]
    pub floating: bool,
    /// 窗口内容（整棵树，走 [`ViewNode::validate`]）。
    pub view: ViewNode,
}

impl WindowSpec {
    /// 校验并裁剪：非法 id / 标题 / 尺寸 / 视图一律拒绝，合法尺寸被夹到边界内。
    ///
    /// 尺寸是**裁剪**而不是拒绝：插件写 `width: 99999` 只是想「尽量宽」，
    /// 为这个把整个窗口开失败没有意义；id 与视图则是**拒绝**，因为它们决定了
    /// 事件路由与渲染安全，不存在「差不多能用」的中间态。
    pub fn normalized(mut self) -> Result<Self, WindowError> {
        if !is_valid_node_id(&self.window_id) {
            return Err(WindowError::InvalidWindowId(self.window_id));
        }
        if self.title.chars().count() > MAX_WINDOW_TITLE_LEN {
            return Err(WindowError::TitleTooLong);
        }
        if self.title.trim().is_empty() {
            self.title = "插件窗口".to_string();
        }
        self.width = Some(clamp_dimension(
            self.width,
            MIN_WINDOW_WIDTH,
            MAX_WINDOW_WIDTH,
            DEFAULT_WINDOW_WIDTH,
        )?);
        self.height = Some(clamp_dimension(
            self.height,
            MIN_WINDOW_HEIGHT,
            MAX_WINDOW_HEIGHT,
            DEFAULT_WINDOW_HEIGHT,
        )?);
        self.view.validate().map_err(WindowError::InvalidView)?;
        Ok(self)
    }

    /// 裁剪后的宽度（`normalized` 之后必然有值）。
    pub fn width_or_default(&self) -> f32 {
        self.width.unwrap_or(DEFAULT_WINDOW_WIDTH)
    }

    /// 裁剪后的高度（`normalized` 之后必然有值）。
    pub fn height_or_default(&self) -> f32 {
        self.height.unwrap_or(DEFAULT_WINDOW_HEIGHT)
    }
}

/// `update_window` 请求（插件 → 宿主）：整树替换或增量补丁，二选一。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowUpdate {
    /// 目标子窗口 id。
    pub window_id: String,
    /// 整树替换。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewNode>,
    /// 增量补丁（与 `view` 互斥；同时给出时以 `view` 为准）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patches: Option<Vec<ViewPatchOp>>,
}

impl WindowUpdate {
    /// 校验：id 合法、至少给了一种更新方式、视图合法。
    pub fn validate(&self) -> Result<(), WindowError> {
        if !is_valid_node_id(&self.window_id) {
            return Err(WindowError::InvalidWindowId(self.window_id.clone()));
        }
        match (&self.view, &self.patches) {
            (None, None) => Err(WindowError::EmptyUpdate),
            (Some(view), _) => view.validate().map_err(WindowError::InvalidView),
            (None, Some(patches)) => {
                if patches.is_empty() {
                    return Err(WindowError::EmptyUpdate);
                }
                Ok(())
            }
        }
    }
}

/// `close_window` 请求（插件 → 宿主）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowClose {
    /// 目标子窗口 id。
    pub window_id: String,
}

impl WindowClose {
    /// 校验窗口 id。
    pub fn validate(&self) -> Result<(), WindowError> {
        if !is_valid_node_id(&self.window_id) {
            return Err(WindowError::InvalidWindowId(self.window_id.clone()));
        }
        Ok(())
    }
}

/// 窗口请求校验错误。
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum WindowError {
    /// 窗口 id 非法（空、超长、含非法字符）。
    #[error("窗口 id 非法：`{0}`")]
    InvalidWindowId(String),
    /// 标题超长。
    #[error("窗口标题超过 {MAX_WINDOW_TITLE_LEN} 字符")]
    TitleTooLong,
    /// 尺寸不是有限数。
    #[error("窗口尺寸必须是有限数")]
    InvalidDimension,
    /// 视图非法。
    #[error("窗口视图非法：{0}")]
    InvalidView(ViewError),
    /// 既没有 `view` 也没有 `patches`。
    #[error("update_window 必须提供 view 或 patches")]
    EmptyUpdate,
}

/// 尺寸裁剪：非有限数直接拒绝，其余夹到 `[min, max]`。
fn clamp_dimension(
    value: Option<f32>,
    min: f32,
    max: f32,
    fallback: f32,
) -> Result<f32, WindowError> {
    match value {
        None => Ok(fallback),
        Some(value) if !value.is_finite() => Err(WindowError::InvalidDimension),
        Some(value) => Ok(value.clamp(min, max)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::MAX_NODE_ID_LEN;

    fn spec(window_id: &str) -> WindowSpec {
        WindowSpec {
            window_id: window_id.to_string(),
            title: "预览".to_string(),
            width: Some(600.0),
            height: Some(400.0),
            floating: false,
            view: ViewNode::text("内容"),
        }
    }

    #[test]
    fn valid_spec_roundtrips_and_keeps_its_size() -> Result<(), serde_json::Error> {
        let normalized = spec("preview")
            .normalized()
            .unwrap_or_else(|error| panic!("合法窗口必须通过：{error}"));
        assert_eq!(normalized.width_or_default(), 600.0);
        assert_eq!(normalized.height_or_default(), 400.0);
        let json = serde_json::to_string(&normalized)?;
        assert_eq!(serde_json::from_str::<WindowSpec>(&json)?, normalized);
        Ok(())
    }

    #[test]
    fn window_ids_follow_node_id_rules() {
        for bad in ["", "has space", "路径", &"w".repeat(MAX_NODE_ID_LEN + 1)] {
            assert!(matches!(
                spec(bad).normalized(),
                Err(WindowError::InvalidWindowId(_))
            ));
        }
        for good in ["preview", "tool-bar", "win.1", "a:b"] {
            assert!(spec(good).normalized().is_ok(), "{good} 应当是合法窗口 id");
        }
    }

    #[test]
    fn sizes_are_clamped_and_nan_is_rejected() {
        let mut tiny = spec("w");
        tiny.width = Some(10.0);
        tiny.height = Some(1.0);
        let normalized = tiny.normalized().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(normalized.width_or_default(), MIN_WINDOW_WIDTH);
        assert_eq!(normalized.height_or_default(), MIN_WINDOW_HEIGHT);

        let mut huge = spec("w");
        huge.width = Some(1.0e9);
        huge.height = Some(1.0e9);
        let normalized = huge.normalized().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(normalized.width_or_default(), MAX_WINDOW_WIDTH);
        assert_eq!(normalized.height_or_default(), MAX_WINDOW_HEIGHT);

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut broken = spec("w");
            broken.width = Some(bad);
            assert!(matches!(
                broken.normalized(),
                Err(WindowError::InvalidDimension)
            ));
        }
    }

    #[test]
    fn missing_size_and_title_fall_back_to_defaults() {
        let mut bare = spec("w");
        bare.width = None;
        bare.height = None;
        bare.title = "   ".to_string();
        let normalized = bare.normalized().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(normalized.width_or_default(), DEFAULT_WINDOW_WIDTH);
        assert_eq!(normalized.height_or_default(), DEFAULT_WINDOW_HEIGHT);
        assert_eq!(normalized.title, "插件窗口");
    }

    #[test]
    fn invalid_view_is_rejected() {
        let mut broken = spec("w");
        broken.view = ViewNode::button("", "无 id");
        assert!(matches!(
            broken.normalized(),
            Err(WindowError::InvalidView(_))
        ));
    }

    #[test]
    fn title_length_is_bounded() {
        let mut long = spec("w");
        long.title = "标".repeat(MAX_WINDOW_TITLE_LEN + 1);
        assert!(matches!(long.normalized(), Err(WindowError::TitleTooLong)));
    }

    #[test]
    fn update_requires_exactly_one_payload() {
        let none = WindowUpdate {
            window_id: "w".to_string(),
            view: None,
            patches: None,
        };
        assert!(matches!(none.validate(), Err(WindowError::EmptyUpdate)));

        let empty_patches = WindowUpdate {
            window_id: "w".to_string(),
            view: None,
            patches: Some(Vec::new()),
        };
        assert!(matches!(
            empty_patches.validate(),
            Err(WindowError::EmptyUpdate)
        ));

        let full = WindowUpdate {
            window_id: "w".to_string(),
            view: Some(ViewNode::text("新")),
            patches: None,
        };
        assert!(full.validate().is_ok());

        let bad_id = WindowUpdate {
            window_id: String::new(),
            view: Some(ViewNode::text("新")),
            patches: None,
        };
        assert!(matches!(
            bad_id.validate(),
            Err(WindowError::InvalidWindowId(_))
        ));
    }

    #[test]
    fn close_requires_a_valid_window_id() {
        assert!(WindowClose {
            window_id: "w".to_string()
        }
        .validate()
        .is_ok());
        assert!(WindowClose {
            window_id: String::new()
        }
        .validate()
        .is_err());
    }
}
