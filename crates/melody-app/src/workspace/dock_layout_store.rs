//! Dock 布局快照的编解码、版本校验与面板名校验。
//!
//! `gpui_component::dock` 只负责“把布局序列化成 `DockAreaState`”，它对
//! “这份快照还能不能安全恢复”没有意见。这一层补上策略：
//!
//! - JSON 为空、无法解析、版本不兼容、引用了未注册面板 → 一律返回错误，
//!   由调用方 `tracing::warn!` 后无感回退默认布局；
//! - 校验通过才交给 `DockArea::load`，因此 `load` 永远不会因为未知面板
//!   而在界面上留下一个画不出东西的占位面板。
//!
//! 这里不触碰任何 GPUI 视图，所以全部逻辑都能用普通 `#[test]` 覆盖。

use gpui_kit::base::dock::{DockAreaState, PanelInfo, PanelState};

/// 当前 Dock 布局 schema 版本，写入 `DockAreaState::version`。
pub const DOCK_LAYOUT_VERSION: usize = 1;

/// 内置面板：资料列表。
pub const PANEL_LIBRARY_LIST: &str = "melody.library-list";
/// 内置面板：条目预览。
pub const PANEL_DETAIL_PREVIEW: &str = "melody.detail-preview";
/// 内置面板：便签。
pub const PANEL_QUICK_NOTES: &str = "melody.quick-notes";
/// 内置面板：活动日志。
pub const PANEL_ACTIVITY_LOG: &str = "melody.activity-log";

/// 全部已注册面板类型名（用于菜单与恢复校验）。
pub const REGISTERED_PANELS: [&str; 4] = [
    PANEL_LIBRARY_LIST,
    PANEL_DETAIL_PREVIEW,
    PANEL_QUICK_NOTES,
    PANEL_ACTIVITY_LOG,
];

/// 容器节点名，与 `gpui-base` 的持久化契约一致，**不可修改**。
const STACK_PANEL_NAME: &str = "StackPanel";
/// 标签组节点名，同上。
const TAB_PANEL_NAME: &str = "TabPanel";

/// 布局快照无法安全恢复的原因。
#[derive(Debug, thiserror::Error)]
pub enum DockLayoutError {
    /// 快照为空字符串。
    #[error("Dock 布局快照为空")]
    Empty,
    /// JSON 语法或结构错误。
    #[error("Dock 布局快照解析失败")]
    Parse(#[source] serde_json::Error),
    /// schema 版本不兼容。
    #[error("Dock 布局版本不兼容：{found:?}（期望 {expected}）")]
    Version {
        /// 快照里记录的版本。
        found: Option<usize>,
        /// 当前构建支持的版本。
        expected: usize,
    },
    /// 引用了未注册的面板类型。
    #[error("Dock 布局引用了未注册的面板：{0}")]
    UnknownPanel(String),
    /// 树结构不合法（例如标签组里嵌套了分屏）。
    #[error("Dock 布局结构不合法：{0}")]
    Malformed(String),
}

/// 序列化为 JSON 字符串。
pub fn encode(state: &DockAreaState) -> Result<String, serde_json::Error> {
    serde_json::to_string(state)
}

/// 解析并校验一份布局快照。
pub fn decode(json: &str) -> Result<DockAreaState, DockLayoutError> {
    let trimmed = json.trim();
    if trimmed.is_empty() {
        return Err(DockLayoutError::Empty);
    }

    let state: DockAreaState = serde_json::from_str(trimmed).map_err(DockLayoutError::Parse)?;

    if state.version != Some(DOCK_LAYOUT_VERSION) {
        return Err(DockLayoutError::Version {
            found: state.version,
            expected: DOCK_LAYOUT_VERSION,
        });
    }

    validate_node(&state.center)?;
    for dock in [&state.left_dock, &state.right_dock, &state.bottom_dock]
        .into_iter()
        .flatten()
    {
        validate_node(dock.panel())?;
    }

    Ok(state)
}

/// 启动时把“配置里有没有可用快照”收敛成一个二选一的决策。
///
/// 返回 `Ok` 时使用快照，返回 `Err` 时调用方安装默认布局；错误值只用于
/// 打日志，绝不向上传播成 panic。
pub fn resolve_startup_layout(json: Option<&str>) -> Result<DockAreaState, DockLayoutError> {
    match json {
        Some(json) => decode(json),
        None => Err(DockLayoutError::Empty),
    }
}

/// 递归校验一个节点的结构与面板名。
fn validate_node(state: &PanelState) -> Result<(), DockLayoutError> {
    match &state.info {
        PanelInfo::Stack { sizes, .. } => {
            if state.panel_name != STACK_PANEL_NAME {
                return Err(DockLayoutError::UnknownPanel(state.panel_name.clone()));
            }
            if sizes.len() != state.children.len() {
                return Err(DockLayoutError::Malformed(
                    "分屏尺寸数量与子节点不一致".into(),
                ));
            }
            for child in &state.children {
                validate_node(child)?;
            }
            Ok(())
        }
        PanelInfo::Tabs { .. } => {
            if state.panel_name != TAB_PANEL_NAME {
                return Err(DockLayoutError::UnknownPanel(state.panel_name.clone()));
            }
            for child in &state.children {
                // 标签组里只允许叶子面板，嵌套容器是被打散的旧格式。
                if !child.children.is_empty() {
                    return Err(DockLayoutError::Malformed(format!(
                        "标签组内不允许嵌套容器：{}",
                        child.panel_name
                    )));
                }
                if matches!(child.info, PanelInfo::Stack { .. } | PanelInfo::Tabs { .. }) {
                    return Err(DockLayoutError::Malformed(format!(
                        "标签组内的容器节点：{}",
                        child.panel_name
                    )));
                }
                validate_panel_name(child)?;
            }
            Ok(())
        }
        PanelInfo::Panel(_) => {
            // 容器名 + 叶子 info 是旧写入器留下的空容器，读取时会被展开成
            // 空分屏/空标签组，属于合法输入。
            if state.panel_name == STACK_PANEL_NAME || state.panel_name == TAB_PANEL_NAME {
                return Ok(());
            }
            validate_panel_name(state)
        }
    }
}

/// 叶子面板必须来自 [`REGISTERED_PANELS`]。
fn validate_panel_name(state: &PanelState) -> Result<(), DockLayoutError> {
    if REGISTERED_PANELS.contains(&state.panel_name.as_str()) {
        Ok(())
    } else {
        Err(DockLayoutError::UnknownPanel(state.panel_name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::base::dock::{DockPlacement, DockState, PanelInfo, PanelState};
    use gpui_kit::px;

    use super::*;

    /// 测试辅助：把“必须能序列化”的断言集中在一处，避免在测试里用
    /// `.expect()`（工作区 lints 禁止，UI/持久化路径与测试一视同仁）。
    fn encode_ok(state: &DockAreaState) -> String {
        match encode(state) {
            Ok(json) => json,
            Err(error) => panic!("布局必须可以序列化：{error}"),
        }
    }

    fn decode_ok(json: &str) -> DockAreaState {
        match decode(json) {
            Ok(state) => state,
            Err(error) => panic!("自己写出的布局必须可以读回：{error}"),
        }
    }

    fn leaf(name: &str) -> PanelState {
        PanelState::new(name)
    }

    fn tabs(panels: &[&str]) -> PanelState {
        PanelState {
            panel_name: TAB_PANEL_NAME.to_string(),
            children: panels.iter().map(|name| leaf(name)).collect(),
            info: PanelInfo::tabs(1),
        }
    }

    fn h_split(children: Vec<PanelState>, sizes: Vec<f32>) -> PanelState {
        PanelState {
            panel_name: STACK_PANEL_NAME.to_string(),
            children,
            info: PanelInfo::stack(
                sizes.into_iter().map(px).collect(),
                gpui_kit::Axis::Horizontal,
            ),
        }
    }

    /// 一份覆盖“嵌套分屏 + 多标签 + 底部 dock”的真实布局。
    fn sample_layout() -> DockAreaState {
        DockAreaState {
            version: Some(DOCK_LAYOUT_VERSION),
            center: h_split(
                vec![
                    tabs(&[PANEL_LIBRARY_LIST]),
                    h_split(
                        vec![tabs(&[PANEL_DETAIL_PREVIEW]), tabs(&[PANEL_ACTIVITY_LOG])],
                        vec![420.0, 240.0],
                    ),
                ],
                vec![320.0, 640.0],
            ),
            left_dock: None,
            right_dock: Some(DockState::new(
                tabs(&[PANEL_QUICK_NOTES]),
                DockPlacement::Right,
                px(260.),
                true,
            )),
            bottom_dock: Some(DockState::new(
                tabs(&[PANEL_QUICK_NOTES, PANEL_ACTIVITY_LOG]),
                DockPlacement::Bottom,
                px(200.),
                false,
            )),
        }
    }

    #[test]
    fn encode_decode_roundtrips_the_whole_layout() {
        let original = sample_layout();
        let json = encode_ok(&original);
        let decoded = decode_ok(&json);

        assert_eq!(decoded, original, "往返必须完全一致（含嵌套与 dock 状态）");
        // 一次再编码必须产出相同的字符串，说明读回没有丢掉任何字段。
        assert_eq!(encode_ok(&decoded), json);
    }

    #[test]
    fn corrupted_json_falls_back_instead_of_panicking() {
        for damaged in [
            "",
            "   ",
            "{",
            "{ \"center\": ",
            "not json at all",
            "[]",
            "{\"center\":{\"panel_name\":\"x\",\"children\":[],\"info\":\"Tabs\"}}",
        ] {
            let result = resolve_startup_layout(Some(damaged));
            assert!(
                result.is_err(),
                "损坏的快照必须返回错误以触发默认布局回退：{damaged:?}"
            );
            // 错误必须能显示成中文文案（`Display` 由 thiserror 生成）。
            let message = result
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(!message.is_empty());
        }

        // 配置里没有快照时同样回退。
        assert!(matches!(
            resolve_startup_layout(None),
            Err(DockLayoutError::Empty)
        ));

        // 合法快照必须仍然可用，证明上面的回退不是因为“一律报错”。
        let json = encode_ok(&sample_layout());
        assert!(resolve_startup_layout(Some(&json)).is_ok());
    }

    #[test]
    fn version_mismatch_is_rejected() {
        let mut state = sample_layout();
        state.version = Some(DOCK_LAYOUT_VERSION + 1);

        let json = encode_ok(&state);
        match decode(&json) {
            Err(DockLayoutError::Version { found, expected }) => {
                assert_eq!(found, Some(DOCK_LAYOUT_VERSION + 1));
                assert_eq!(expected, DOCK_LAYOUT_VERSION);
            }
            other => panic!("版本不兼容必须被拒绝，实际为 {other:?}"),
        }

        // 没有版本号的旧快照同样拒绝：无法判断结构是否兼容。
        let mut unversioned = sample_layout();
        unversioned.version = None;
        let json = encode_ok(&unversioned);
        assert!(matches!(
            decode(&json),
            Err(DockLayoutError::Version { found: None, .. })
        ));
    }

    #[test]
    fn unknown_panel_name_is_rejected() {
        let mut state = sample_layout();
        state.center = h_split(vec![tabs(&["melody.removed-panel"])], vec![320.0]);

        let json = encode_ok(&state);
        match decode(&json) {
            Err(DockLayoutError::UnknownPanel(name)) => {
                assert_eq!(name, "melody.removed-panel");
            }
            other => panic!("未知面板必须被拒绝，实际为 {other:?}"),
        }
    }

    #[test]
    fn unknown_panel_inside_a_dock_is_rejected_too() {
        let mut state = sample_layout();
        state.bottom_dock = Some(DockState::new(
            tabs(&[PANEL_QUICK_NOTES, "melody.ghost"]),
            DockPlacement::Bottom,
            px(200.),
            true,
        ));

        let json = encode_ok(&state);
        assert!(matches!(
            decode(&json),
            Err(DockLayoutError::UnknownPanel(name)) if name == "melody.ghost"
        ));
    }

    #[test]
    fn malformed_tag_groups_are_rejected() {
        let mut state = sample_layout();
        // 标签组里塞一个分屏容器：旧写入器可能产生，但读取方无法还原标签语义。
        state.center = tabs(&[]);
        state.center.children = vec![PanelState {
            panel_name: STACK_PANEL_NAME.to_string(),
            children: vec![leaf(PANEL_LIBRARY_LIST)],
            info: PanelInfo::tabs(0),
        }];

        let json = encode_ok(&state);
        assert!(matches!(decode(&json), Err(DockLayoutError::Malformed(_))));
    }

    #[test]
    fn empty_tag_group_survives_a_round_trip() {
        // 旧写入器的“空标签组”缺陷：TabPanel + Panel(Null)。读回来是空组，
        // 而不是一个未知面板。
        let state = DockAreaState {
            version: Some(DOCK_LAYOUT_VERSION),
            center: h_split(vec![tabs(&[])], vec![320.0]),
            left_dock: None,
            right_dock: None,
            bottom_dock: None,
        };

        let json = encode_ok(&state);
        assert!(decode(&json).is_ok());
    }

    #[test]
    fn every_registered_panel_name_is_distinct_and_nonempty() {
        for name in REGISTERED_PANELS {
            assert!(!name.is_empty());
            assert_eq!(
                REGISTERED_PANELS
                    .iter()
                    .filter(|other| *other == &name)
                    .count(),
                1,
                "面板类型名重复：{name}"
            );
        }
    }
}
