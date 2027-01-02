#![allow(clippy::expect_used, clippy::unwrap_used)]

use super::selection_quote::MessageRole as QuoteRole;
use super::{
    assistant_markdown_style, choice_current, is_full_access_look, mode_choice_label, mode_look,
    mode_option_label, next_mode, outline, split_model_trigger_parts, AttachedFile, CopyPhase,
    CopyTarget, ModeLook, ModelTriggerParts, QueuedPrompt, SessionOptions, TerminalTab,
    WorkbenchSidebar, WorkbenchView, ARCHIVE_UNDO_WINDOW, DELETE_UNDO_WINDOW, HEADER_HEIGHT,
};
use crate::app_state::AppState;
use crate::shell::routines_scheduler;
use crate::shell::workbench::chat::{AssistantBlock, Block, ChatDefaults, ChatState};
use crate::shell::workbench::context_panel::ContextTab;
use crate::shell::workbench::handoff;
use crate::shell::workbench::home::{HomeMode, HOME_GREETING};
use crate::shell::workbench::home_composer;
use crate::shell::workbench::home_pickup;
use crate::shell::workbench::store::{workbench_db_path, WorkbenchStore, WorkspaceNode};
use crate::shell::workbench::workflow::{WorkflowRunPhase, WorkflowStepState};
use crate::terminal_surface::TerminalPane;
use agents_db::{Delegation, Message, MessageRepo, MessageRole, Session, SessionStatus, Workspace};
use gpui_kit::base::TextViewStyle;
use gpui_kit::component::Root;
use gpui_kit::{
    point, px, size, AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, Pixels,
    ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase, VisualTestContext,
};
use melody_core::routines::{Routine, RoutineList, RoutineSchedule};
use melody_core::{AppConfig, ConfigStore, CustomAgentConfig};
use melody_engine::types::{ForkMethod, ForkResult, SteerResult, ToolCallView};
use melody_engine::{
    AgentAcpState, AgentDistribution, AgentSummary, EngineCmd, EngineEvent, GitOutcome, RpcId,
    SessionChoice,
};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

const WINDOW_W: f32 = 1450.0;
const WINDOW_H: f32 = 843.0;

fn long_markdown_table(rows: usize) -> String {
    let mut text = String::from("| 序号 | 名称 | 说明 |\n| --- | --- | --- |\n");
    for index in 0..rows {
        text.push_str(&format!(
            "| {index} | 第 {index} 行 | 这是一段足够长的说明文字，用来把表格撑到远超一屏的高度 |\n"
        ));
    }
    text
}

/// 配置根目录指向一个普通文件之下：`WorkbenchStore::open` 必然失败，
/// 于是 store/engine 都是 None，测试不碰真实数据库、也不拉引擎子进程。
fn blocked_config_store(dir: &Path) -> ConfigStore {
    let blocker = dir.join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("写占位文件");
    ConfigStore::new(blocker.join("config"))
}

/// 建一个只含一条用户消息的工作台视图（供复制按钮布局 / 反馈几何测试复用）。
fn copy_fixture(
    cx: &mut TestAppContext,
    reduce_motion: bool,
    user_text: String,
) -> (
    Entity<WorkbenchView>,
    &mut VisualTestContext,
    String,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut config = AppConfig::default();
    config.appearance.reduce_motion = reduce_motion;
    let app_state =
        cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
    let (view, window_cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    window_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user(user_text);
    view.update(window_cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    window_cx.run_until_parked();
    window_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    (view, window_cx, session_id, dir)
}

fn scroll_state(
    cx: &mut VisualTestContext,
    view: &Entity<WorkbenchView>,
    session: &str,
) -> (Pixels, Pixels) {
    cx.update(|_, cx| {
        let view = view.read(cx);
        let chat = view.chats.get(session).expect("会话已注入");
        (chat.scroll.offset().y, chat.scroll.max_offset().y)
    })
}

#[gpui_kit::test]
fn long_markdown_table_keeps_composer_visible_and_scrollable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.blocks.push(Block::Assistant(AssistantBlock {
        text: long_markdown_table(100),
        thinking: String::new(),
        thinking_open: false,
        streaming: false,
        usage: None,
        duration_ms: 0,
        message_id: None,
        created_at: None,
    }));
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let root = cx.debug_bounds("wb-root").expect("wb-root");
    let chat_box = cx.debug_bounds("wb-chat").expect("wb-chat");
    let transcript = cx.debug_bounds("wb-transcript").expect("wb-transcript");
    for selector in [
        "wb-header-board",
        "wb-header-files",
        "wb-header-side-chat",
        "wb-header-context-panel",
        "wb-header-session-menu",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "默认顶栏应保留 Kettu 对齐按钮 {selector}"
        );
    }
    for selector in [
        "wb-header-new-session",
        "wb-refresh",
        "wb-harness-toggle",
        "wb-header-split",
        "wb-header-split-close",
        "wb-header-terminal",
        "wb-header-delegate-slot",
        "wb-header-handoff",
        "wb-header-native-fork",
        "wb-header-worktree-session",
        "wb-header-import-sessions",
    ] {
        assert!(
            cx.debug_bounds(selector).is_none(),
            "多余或条件未满足的顶栏按钮 {selector} 不应默认出现在顶栏"
        );
    }
    open_session_menu(cx);
    let delegate = cx
        .debug_bounds("wb-header-delegate-slot")
        .expect("委派项应在「会话操作」菜单里");
    assert!(delegate.size.width > px(0.0), "委派键宽度为 0");
    for selector in [
        "wb-header-handoff",
        "wb-header-native-fork",
        "wb-header-worktree-session",
        "wb-header-import-sessions",
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "「会话操作」菜单应包含 {selector}"
        );
    }
    let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
    assert!(
        cx.debug_bounds("wb-terminal-collapsed").is_none(),
        "终端未打开时底部不应常驻折叠条"
    );

    assert!(root.size.height >= px(WINDOW_H - 1.0) && root.size.height <= px(WINDOW_H + 1.0));
    // 关键回归 1：对话区被限高在窗口内，而不是被长表格撑成 2000px。
    assert!(
        chat_box.size.height <= px(WINDOW_H - HEADER_HEIGHT + 1.0),
        "wb-chat 高度 {} 超过窗口 {} 减去顶栏后的高度",
        chat_box.size.height,
        WINDOW_H
    );
    assert!(chat_box.bottom() <= px(WINDOW_H));
    // 对话区必须占满「顶栏之下、窗口底边之上」，不能缩成内容高度。
    assert!(
        chat_box.size.height >= px(WINDOW_H - HEADER_HEIGHT - 1.0),
        "wb-chat 高度 {} 没有占满主区 {}",
        chat_box.size.height,
        WINDOW_H - HEADER_HEIGHT
    );
    // 关键回归 2：Composer 完整可见，且贴住窗口底边。
    assert!(
        composer.top() > transcript.top() && composer.bottom() <= px(WINDOW_H + 1.0),
        "composer {:?} 被挤出视口（窗口高 {WINDOW_H}）",
        composer
    );
    assert!(
        (composer.bottom() - px(WINDOW_H)).abs() <= px(1.0),
        "composer 底边 {:?} 未贴住窗口底边",
        composer.bottom(),
    );
    // 关键回归 3：transcript 是真正的滚动视口。
    let (offset, max) = scroll_state(cx, &view, &session_id);
    assert!(
        max > transcript.size.height,
        "transcript 视口 {} 没有滚动范围（max_offset {max}）",
        transcript.size.height
    );
    assert!(
        max + offset <= px(4.0),
        "首帧应贴底：offset {offset} / max {max}"
    );

    // 关键回归 4：滚轮向上真的改变偏移，且不会被贴底逻辑抢回。
    let wheel_at = point(transcript.center().x, transcript.center().y);
    cx.simulate_event(ScrollEvent {
        position: wheel_at,
        delta: ScrollDelta::Pixels(point(px(0.0), px(180.0))),
        modifiers: Default::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let (offset_up, _) = scroll_state(cx, &view, &session_id);
    assert!(
        offset_up > offset + px(100.0),
        "向上滚后偏移 {offset_up} 没有离开底部（原 {offset}）"
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let (offset_hold, _) = scroll_state(cx, &view, &session_id);
    assert!(
        (offset_hold - offset_up).abs() <= px(1.0),
        "向上滚后又被自动拉回：{offset_up} → {offset_hold}"
    );

    // 滚轮向下回到最底：偏移被夹到底部，可滚到最后一行。
    cx.simulate_event(ScrollEvent {
        position: wheel_at,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-(f32::from(max) + 500.0)))),
        modifiers: Default::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let (offset_bottom, max_bottom) = scroll_state(cx, &view, &session_id);
    assert!(
        max_bottom + offset_bottom <= px(4.0),
        "向下滚到底失败：offset {offset_bottom} / max {max_bottom}"
    );

    // 右栏打开时依然严格限高、Composer 依然可见可滚。
    view.update(cx, |view, cx| {
        view.context_panel_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let chat_with_panel = cx.debug_bounds("wb-chat").expect("wb-chat");
    let composer_with_panel = cx.debug_bounds("wb-composer").expect("wb-composer");
    assert!(chat_with_panel.size.height <= px(WINDOW_H - HEADER_HEIGHT + 1.0));
    assert!(
        composer_with_panel.bottom() <= px(WINDOW_H + 1.0),
        "右栏打开后 composer 被挤出视口：{:?}",
        composer_with_panel
    );
    let (_, max_with_panel) = scroll_state(cx, &view, &session_id);
    assert!(max_with_panel > px(0.0));
}

/// 会话底栏最坏情况：长模型名 + 长模式名 + 插件入口都在时，发送键仍要
/// 留在输入框里，不能被挤出右边缘。
#[gpui_kit::test]
fn session_footer_keeps_send_button_inside_composer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let long_model = "magpie/opencode-go/deepseek-v4.1-flash";
    let agent = AgentSummary {
        id: "claude-code".to_string(),
        name: "Claude Code".to_string(),
        description: String::new(),
        installed: true,
        version: None,
        managed_version: None,
        acp: AgentAcpState::Ready,
        acp_note: None,
        install_hint: None,
        distribution: None,
    };
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("你好".to_string());
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.agents = vec![agent];
        view.options.insert(
            session_id.clone(),
            SessionOptions {
                models: vec![SessionChoice {
                    id: long_model.to_string(),
                    name: long_model.to_string(),
                }],
                modes: vec![SessionChoice {
                    id: "plan".to_string(),
                    name: "Plan Mode With A Long Name".to_string(),
                }],
                efforts: vec![SessionChoice {
                    id: "max".to_string(),
                    name: "Max".to_string(),
                }],
                current_mode: Some("plan".to_string()),
                current_effort: Some("max".to_string()),
            },
        );
        view.chats.insert(session_id.clone(), chat);
        view.set_composer_pref(cx, |settings| {
            settings.composer_model = Some(long_model.to_string())
        });
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
    let send = cx.debug_bounds("wb-composer-action").expect("发送键应存在");
    assert!(send.size.width > px(0.0), "发送键宽度为 0");
    assert!(
        send.right() <= composer.right() + px(1.0),
        "发送键被挤出输入框：send {send:?} composer {composer:?}"
    );
}

#[gpui_kit::test]
fn copy_action_never_overlaps_the_user_bubble(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("你好".to_string());
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id, chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let row = cx.debug_bounds("wb-user-row-0").expect("wb-user-row-0");
    let bubble = cx
        .debug_bounds("wb-user-bubble-0")
        .expect("wb-user-bubble-0");
    let copy = cx.debug_bounds("wb-copy-0").expect("wb-copy-0");
    assert!(copy.size.width > px(0.0), "复制图标宽度为 0");
    assert!(
        copy.right() <= row.right() + px(1.0),
        "复制图标超出右边界：copy {copy:?} row {row:?}"
    );
    assert!(
        copy.top() >= bubble.bottom() - px(1.0),
        "复制图标应位于气泡下方操作条且不压正文：copy {copy:?} bubble {bubble:?}"
    );
}

#[gpui_kit::test]
fn copy_actions_copy_message_and_code_block_with_copied_feedback(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let assistant_markdown = "回答如下：\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n";
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("  你好，世界  \n".to_string());
    chat.delta(false, assistant_markdown);
    chat.finished(
        melody_engine::TurnUsage::default(),
        0,
        ChatDefaults::default(),
    );
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    };
    draw(cx);
    draw(cx);

    let clipboard = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    };
    let phase = |cx: &mut VisualTestContext, target: CopyTarget| {
        view.read_with(cx, |view, _| {
            view.chats
                .get(&session_id)
                .and_then(|chat| chat.copy_phases(Instant::now()).get(&target).copied())
        })
    };

    // 用户消息：复制真实原文（去掉首尾空白），并显示短时反馈。
    let copy = cx.debug_bounds("wb-copy-0").expect("用户消息复制按钮");
    cx.simulate_click(copy.center(), Modifiers::default());
    draw(cx);
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("你好，世界"),
        "复制用户消息应写入去掉首尾空白的原文"
    );
    let user_target = CopyTarget::UserMessage { block: 0 };
    assert_eq!(phase(cx, user_target), Some(CopyPhase::Copied));
    assert!(
        cx.debug_bounds("wb-copy-feedback-0").is_none(),
        "紧凑用户消息只切换勾选图标与 aria/tooltip，不渲染悬浮文字"
    );

    // 助手回复：复制完整 Markdown 正文。
    let assistant_copy = cx
        .debug_bounds("wb-assistant-copy-1")
        .expect("助手回复复制按钮");
    cx.simulate_click(assistant_copy.center(), Modifiers::default());
    draw(cx);
    assert_eq!(
        clipboard(cx).as_deref(),
        Some(assistant_markdown.trim()),
        "复制助手回复应写入完整 Markdown 正文"
    );
    let assistant_target = CopyTarget::AssistantMessage { block: 1 };
    assert_eq!(phase(cx, assistant_target), Some(CopyPhase::Copied));

    // 围栏代码块：复制真实代码文本（不含围栏与语言行）。
    let code_copy = cx
        .debug_bounds("wb-code-copy-1")
        .expect("代码块复制按钮应渲染");
    assert!(code_copy.size.width > px(0.) && code_copy.size.height > px(0.));
    cx.simulate_click(code_copy.center(), Modifiers::default());
    draw(cx);
    assert_eq!(
        clipboard(cx).as_deref(),
        Some("fn main() {\n    println!(\"hi\");\n}"),
        "复制代码块应写入围栏内的真实代码文本"
    );
    let code_copied = view.read_with(cx, |view, _| {
        view.chats.get(&session_id).is_some_and(|chat| {
            chat.copy_phases(Instant::now())
                .iter()
                .any(|(target, phase)| {
                    matches!(target, CopyTarget::CodeBlock { block: 1, .. })
                        && *phase == CopyPhase::Copied
                })
        })
    });
    assert!(code_copied, "代码块复制后应记录已复制反馈");

    // 有限反馈：1.5 秒后自动回到空闲并收起提示。
    cx.executor().advance_clock(
        super::copy_action::COPY_FEEDBACK_DURATION + std::time::Duration::from_millis(50),
    );
    cx.run_until_parked();
    draw(cx);
    let remaining = view.read_with(cx, |view, _| {
        view.chats
            .get(&session_id)
            .map(|chat| chat.copy_phases(Instant::now()).len())
            .unwrap_or(0)
    });
    assert_eq!(remaining, 0, "1.5 秒后复制反馈应全部收起");
    assert!(
        cx.debug_bounds("wb-copy-feedback-0").is_none(),
        "复制反馈结束后用户消息不残留任何浮层"
    );
}

/// 建一个展开的工具卡片：入参 / 输出 / 内容按需提供，供工具卡复制测试复用。
fn tool_copy_fixture(
    cx: &mut TestAppContext,
    reduce_motion: bool,
    input: Option<String>,
    output: Option<String>,
    content: String,
) -> (
    Entity<WorkbenchView>,
    &mut VisualTestContext,
    String,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut config = AppConfig::default();
    config.appearance.reduce_motion = reduce_motion;
    let app_state =
        cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
    let (view, window_cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    window_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.blocks.push(Block::Tool {
        view: ToolCallView {
            id: "tool-copy".to_string(),
            tool_name: Some("bash".to_string()),
            plugin_name: None,
            title: "运行命令".to_string(),
            kind: "execute".to_string(),
            status: "completed".to_string(),
            content,
            input,
            output,
            diffs: Vec::new(),
            locations: vec!["src/main.rs".to_string()],
            duration_ms: Some(12),
        },
        expanded: true,
    });
    view.update(window_cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    window_cx.run_until_parked();
    window_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    (view, window_cx, session_id, dir)
}

/// 工具卡片的入参 / 输出 / 内容都能复制真实文本，并走同一套 1.5 秒短时反馈；
/// 默认动效与 `reduce_motion` 下都必须成立。
#[gpui_kit::test]
fn tool_copy_actions_copy_input_output_and_content_with_feedback(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let input = "  {\n  \"command\": \"ls -la\"\n}\n".to_string();
    let output = "\n第一行\n  第二行\n".to_string();
    let content = "  结果正文  \n".to_string();
    for reduce_motion in [false, true] {
        let (view, cx, session_id, _dir) = tool_copy_fixture(
            cx,
            reduce_motion,
            Some(input.clone()),
            Some(output.clone()),
            content.clone(),
        );
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(cx);
        draw(cx);

        let clipboard = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        };
        let phase = |cx: &mut VisualTestContext, target: CopyTarget| {
            view.read_with(cx, |view, _| {
                view.chats
                    .get(&session_id)
                    .and_then(|chat| chat.copy_phases(Instant::now()).get(&target).copied())
            })
        };

        let input_copy = cx
            .debug_bounds("wb-tool-input-copy-0")
            .expect("入参复制按钮应渲染");
        assert!(input_copy.size.width > px(0.) && input_copy.size.height > px(0.));
        cx.simulate_click(input_copy.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            clipboard(cx).as_deref(),
            Some("{\n  \"command\": \"ls -la\"\n}"),
            "reduce_motion={reduce_motion} 复制入参应写入完整入参并去掉首尾空白"
        );
        let input_target = CopyTarget::ToolInput { block: 0 };
        assert_eq!(phase(cx, input_target), Some(CopyPhase::Copied));

        let output_copy = cx
            .debug_bounds("wb-tool-output-copy-0")
            .expect("输出复制按钮应渲染");
        assert!(output_copy.size.width > px(0.) && output_copy.size.height > px(0.));
        cx.simulate_click(output_copy.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            clipboard(cx).as_deref(),
            Some("第一行\n  第二行"),
            "reduce_motion={reduce_motion} 复制输出应保留内部换行与缩进"
        );
        let output_target = CopyTarget::ToolOutput { block: 0 };
        assert_eq!(phase(cx, output_target), Some(CopyPhase::Copied));

        let content_copy = cx
            .debug_bounds("wb-tool-content-copy-0")
            .expect("内容复制按钮应渲染");
        assert!(content_copy.size.width > px(0.) && content_copy.size.height > px(0.));
        cx.simulate_click(content_copy.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            clipboard(cx).as_deref(),
            Some("结果正文"),
            "reduce_motion={reduce_motion} 复制内容应写入去掉首尾空白的内容"
        );
        let content_target = CopyTarget::ToolContent { block: 0 };
        assert_eq!(phase(cx, content_target), Some(CopyPhase::Copied));

        cx.executor().advance_clock(
            super::copy_action::COPY_FEEDBACK_DURATION + std::time::Duration::from_millis(50),
        );
        cx.run_until_parked();
        draw(cx);
        let remaining = view.read_with(cx, |view, _| {
            view.chats
                .get(&session_id)
                .map(|chat| chat.copy_phases(Instant::now()).len())
                .unwrap_or(0)
        });
        assert_eq!(
            remaining, 0,
            "reduce_motion={reduce_motion} 1.5 秒后工具卡复制反馈应收起"
        );
    }
}

/// 没有输出时不渲染复制按钮；空白入参 / 内容显示禁用按钮且点击不假装成功。
#[gpui_kit::test]
fn tool_copy_buttons_hide_missing_sections_and_disable_blank_ones(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (view, cx, session_id, _dir) = tool_copy_fixture(
        cx,
        false,
        Some(" \n\t ".to_string()),
        None,
        "   ".to_string(),
    );
    let draw = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    };
    draw(cx);
    draw(cx);

    let input_copy = cx
        .debug_bounds("wb-tool-input-copy-0")
        .expect("空入参仍诚实展示禁用按钮");
    assert!(
        cx.debug_bounds("wb-tool-output-copy-0").is_none(),
        "没有输出时不应渲染输出复制按钮"
    );
    let content_copy = cx
        .debug_bounds("wb-tool-content-copy-0")
        .expect("空白内容仍诚实展示禁用按钮");
    let before = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    cx.simulate_click(input_copy.center(), Modifiers::default());
    cx.simulate_click(content_copy.center(), Modifiers::default());
    draw(cx);
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        before,
        "空白入参 / 内容不得改写剪贴板"
    );
    let phases = view.read_with(cx, |view, _| {
        view.chats
            .get(&session_id)
            .map(|chat| chat.copy_phases(Instant::now()).len())
            .unwrap_or(0)
    });
    assert_eq!(phases, 0, "空白内容不假装复制成功");
}

/// 用户消息复制按钮与反馈在默认动效与 `reduce_motion` 下都必须留在
/// 右侧窄槽里，不得压到消息气泡或越出行边界。
#[gpui_kit::test]
fn user_copy_feedback_stays_clear_of_bubble_in_both_motion_modes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for reduce_motion in [false, true] {
        let (view, cx, session_id, _dir) =
            copy_fixture(cx, reduce_motion, "你好，世界".to_string());
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(cx);
        draw(cx);

        let row = cx.debug_bounds("wb-user-row-0").expect("wb-user-row-0");
        let bubble = cx
            .debug_bounds("wb-user-bubble-0")
            .expect("wb-user-bubble-0");
        let copy = cx.debug_bounds("wb-copy-0").expect("wb-copy-0");
        assert!(copy.size.width > px(0.) && copy.size.height > px(0.));
        assert!(
            copy.top() >= bubble.bottom() - px(1.0),
            "reduce_motion={reduce_motion} 复制按钮压到消息：copy {copy:?} bubble {bubble:?}"
        );
        assert!(
            copy.right() <= row.right() + px(1.),
            "reduce_motion={reduce_motion} 复制按钮越出右边界：copy {copy:?} row {row:?}"
        );
        assert!(
            copy.top() >= row.top() - px(1.) && copy.bottom() <= row.bottom() + px(1.),
            "reduce_motion={reduce_motion} 复制按钮越出纵向行边界：copy {copy:?} row {row:?}"
        );

        cx.simulate_click(copy.center(), Modifiers::default());
        draw(cx);

        let copied_row = cx.debug_bounds("wb-user-row-0").expect("wb-user-row-0");
        let copied_bubble = cx
            .debug_bounds("wb-user-bubble-0")
            .expect("wb-user-bubble-0");
        let copied_copy = cx.debug_bounds("wb-copy-0").expect("wb-copy-0");
        assert!(
            copied_copy.top() >= copied_bubble.bottom() - px(1.0),
            "reduce_motion={reduce_motion} 已复制状态压到消息：copy {copied_copy:?} bubble {copied_bubble:?}"
        );
        assert!(
            copied_copy.right() <= copied_row.right() + px(1.)
                && copied_copy.top() >= copied_row.top() - px(1.)
                && copied_copy.bottom() <= copied_row.bottom() + px(1.),
            "reduce_motion={reduce_motion} 已复制状态越出行边界：copy {copied_copy:?} row {copied_row:?}"
        );
        assert!(
            cx.debug_bounds("wb-copy-feedback-0").is_none(),
            "reduce_motion={reduce_motion} 紧凑用户消息不渲染悬浮文字 pill"
        );
        assert!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .as_deref()
                == Some("你好，世界")
        );
        let phase = view.read_with(cx, |view, _| {
            view.chats.get(&session_id).and_then(|chat| {
                chat.copy_phases(Instant::now())
                    .get(&CopyTarget::UserMessage { block: 0 })
                    .copied()
            })
        });
        assert_eq!(phase, Some(CopyPhase::Copied));
    }
}

#[test]
fn choice_default_prefers_explicit_then_session_then_probe() {
    assert_eq!(
        choice_current(Some("explicit"), Some("session"), Some("probe")),
        Some("explicit")
    );
    assert_eq!(
        choice_current(None, Some("session"), Some("probe")),
        Some("session")
    );
    assert_eq!(choice_current(None, None, Some("probe")), Some("probe"));
    assert_eq!(choice_current(None, None, None), None);
}

/// 空会话走中央新建对话页：Agent 下拉、大输入框、工作区/分支行依次排开，
/// 输入框居中且不再贴底；有内容的会话仍走 `wb-chat`。
/// 切换 Agent 触发按钮宽度保持稳定，选中项立即更新；下拉展开后列出全部已安装
/// Agent，图标保持 16px 不被压缩。
#[gpui_kit::test]
fn switching_agent_animates_pill_width(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let agent = |id: &str, name: &str| AgentSummary {
        id: id.to_string(),
        name: name.to_string(),
        description: String::new(),
        installed: true,
        version: None,
        managed_version: None,
        acp: AgentAcpState::Ready,
        acp_note: None,
        install_hint: None,
        distribution: None,
    };
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.agents = vec![agent("pi", "Claude Code"), agent("codex", "Codex CLI")];
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let before = cx
        .debug_bounds("wb-new-agents")
        .expect("Agent 下拉触发按钮");
    assert!(
        before.size.width > px(100.0) && before.size.width < px(400.0),
        "Agent 下拉宽度 {} 异常",
        before.size.width
    );
    assert!(
        cx.debug_bounds("wb-new-agent-trigger-icon-pi").is_some(),
        "触发按钮应显示当前 Agent 图标"
    );
    assert!(
        cx.debug_bounds("wb-new-agent-trigger-icon-codex").is_none(),
        "未选中的 Agent 图标不应挤在触发行里"
    );

    view.update(cx, |view, cx| {
        view.choose_composer_agent("codex".to_string(), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let (seq, previous) = view.read_with(cx, |view, _| {
        (view.agent_switch_seq, view.previous_agent_id.clone())
    });
    let after = cx
        .debug_bounds("wb-new-agents")
        .expect("Agent 下拉触发按钮");
    assert_eq!(seq, 1, "切换应推进动画代次");
    assert_eq!(previous.as_deref(), Some("pi"));
    assert!(
        (after.size.width - before.size.width).abs() <= px(1.0),
        "紧凑触发按钮宽度应保持稳定：{} → {}",
        before.size.width,
        after.size.width
    );
    assert!(
        cx.debug_bounds("wb-new-agent-trigger-icon-codex").is_some(),
        "触发按钮应换成新选中的 Agent 图标"
    );
    assert!(
        cx.debug_bounds("wb-new-agent-trigger-icon-pi").is_none(),
        "旧 Agent 图标不应留在触发行"
    );

    // 重复点同一个不重播。
    view.update(cx, |view, cx| {
        view.choose_composer_agent("codex".to_string(), cx);
    });
    assert_eq!(view.read_with(cx, |view, _| view.agent_switch_seq), 1);

    // 点开下拉：全部已安装 Agent 都列在弹出列表里，图标完整 16px。
    let trigger = cx
        .debug_bounds("wb-new-agents")
        .expect("Agent 下拉触发按钮");
    cx.simulate_click(trigger.center(), Modifiers::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    assert!(
        view.read_with(cx, |view, _| view.agent_menu_open),
        "点击触发按钮应展开 Agent 下拉"
    );
    assert!(
        cx.debug_bounds("wb-new-agent-pi").is_some()
            && cx.debug_bounds("wb-new-agent-codex").is_some(),
        "下拉应列出全部已安装 Agent"
    );
    let pi_icon = cx.debug_bounds("wb-new-agent-icon-pi").expect("pi 图标");
    let codex_icon = cx
        .debug_bounds("wb-new-agent-icon-codex")
        .expect("codex 图标");
    assert_eq!(pi_icon.size.width, px(16.0), "pi 图标被压缩");
    assert_eq!(codex_icon.size.width, px(16.0), "codex 图标被压缩");
}

/// 首页 Agent 下拉：搜索过滤、上下键高亮与回车选择，Esc 收起；
/// 选择复用 `choose_composer_agent` 并更新设置。
#[gpui_kit::test]
fn home_agent_dropdown_filters_and_selects_with_keyboard(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), config))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let agent = |id: &str, name: &str| AgentSummary {
        id: id.to_string(),
        name: name.to_string(),
        description: String::new(),
        installed: true,
        version: None,
        managed_version: None,
        acp: AgentAcpState::Ready,
        acp_note: None,
        install_hint: None,
        distribution: None,
    };
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.agents = vec![
            agent("pi", "Claude Code"),
            agent("codex", "Codex CLI"),
            agent("gemini", "Gemini CLI"),
        ];
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("pi".to_string())
        });
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let trigger = cx
        .debug_bounds("wb-new-agents")
        .expect("Agent 下拉触发按钮");
    cx.simulate_click(trigger.center(), Modifiers::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    assert!(view.read_with(cx, |view, _| view.agent_menu_open));

    // 上下键在候选间循环：初始高亮 0，按下移到 1，再按回 0。
    view.update(cx, |view, cx| {
        assert!(view.on_agent_menu_key("down", cx));
    });
    assert_eq!(view.read_with(cx, |view, _| view.agent_highlight), 1);
    view.update(cx, |view, cx| {
        assert!(view.on_agent_menu_key("up", cx));
    });
    assert_eq!(view.read_with(cx, |view, _| view.agent_highlight), 0);

    // 输入搜索词过滤：只剩匹配「codex」的 Codex CLI（Claude Code 不匹配）。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.agent_filter.update(cx, |state, cx| {
                state.set_value("codex", window, cx);
            });
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-new-agent-codex").is_some());
    assert!(cx.debug_bounds("wb-new-agent-pi").is_none());
    assert!(cx.debug_bounds("wb-new-agent-gemini").is_none());

    // 回车选择过滤后的唯一候选：更新 agent 设置并收起。
    view.update(cx, |view, cx| {
        assert!(view.on_agent_menu_key("enter", cx));
    });
    assert!(!view.read_with(cx, |view, _| view.agent_menu_open));
    assert_eq!(
        view.read_with(cx, |view, cx| view.composer_agent_id(cx)),
        "codex"
    );

    // 重新打开后 Esc 收起。
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let trigger = cx
        .debug_bounds("wb-new-agents")
        .expect("Agent 下拉触发按钮");
    cx.simulate_click(trigger.center(), Modifiers::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    assert!(view.read_with(cx, |view, _| view.agent_menu_open));
    view.update(cx, |view, cx| {
        assert!(view.on_agent_menu_key("escape", cx));
    });
    assert!(!view.read_with(cx, |view, _| view.agent_menu_open));

    // 纯过滤函数：按名称 / ID 忽略大小写匹配，空查询返回全部。
    let agents = view.read_with(cx, |view, _| view.agents.clone());
    assert_eq!(home_composer::filter_agents(&agents, "").len(), 3);
    assert_eq!(
        home_composer::filter_agents(&agents, "GEMINI")
            .iter()
            .map(|agent| agent.id.as_str())
            .collect::<Vec<_>>(),
        vec!["gemini"]
    );
    assert!(home_composer::filter_agents(&agents, "missing").is_empty());
}

#[gpui_kit::test]
fn blank_session_renders_centered_hero(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.agents = vec![
            AgentSummary {
                id: "pi".to_string(),
                name: "Claude Code".to_string(),
                description: String::new(),
                installed: true,
                version: None,
                managed_version: None,
                acp: AgentAcpState::Ready,
                acp_note: None,
                install_hint: None,
                distribution: None,
            },
            AgentSummary {
                id: "codex".to_string(),
                name: "Codex CLI".to_string(),
                description: String::new(),
                installed: false,
                version: None,
                managed_version: None,
                acp: AgentAcpState::Ready,
                acp_note: None,
                install_hint: None,
                distribution: None,
            },
        ];
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert!(
        cx.debug_bounds("wb-chat").is_none(),
        "空会话不应再渲染贴底对话区"
    );
    let hero = cx.debug_bounds("wb-chat-new").expect("新建对话页");
    let agents = cx.debug_bounds("wb-new-agents").expect("Agent 行");
    let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
    let context = cx.debug_bounds("wb-new-context").expect("工作区行");

    assert!(
        agents.bottom() <= composer.top() && composer.bottom() <= context.top(),
        "三段顺序错乱：agents {agents:?} composer {composer:?} context {context:?}"
    );
    assert!(
        hero.top() <= agents.top() && context.bottom() <= hero.bottom() + px(1.0),
        "新建对话页内容超出可视区：hero {hero:?} context {context:?}"
    );
    // 输入卡明显高于贴底 Composer（52px 输入 + 30px 底栏）。
    assert!(
        composer.size.height > px(120.0),
        "大输入框高度只有 {}",
        composer.size.height
    );
    assert!(
        (composer.center().x - px(WINDOW_W / 2.0)).abs() <= px(1.0),
        "输入框没有水平居中：{:?}",
        composer
    );
    assert!(
        composer.size.width <= px(880.0) && composer.size.width >= px(800.0),
        "输入框宽度 {} 不在 880 上限内",
        composer.size.width
    );
    // 选中 Agent 带文字、未选中的只有图标：胶囊行必须真的撑开，
    // 且整行仍收在 680 的列宽内。
    assert!(
        agents.size.width > px(100.0) && agents.size.width <= px(880.0),
        "Agent 胶囊行宽度 {} 异常",
        agents.size.width
    );
    // 未安装的 Agent 不进下拉列表；展开后只有已安装的 pi。
    let trigger = cx
        .debug_bounds("wb-new-agents")
        .expect("Agent 下拉触发按钮");
    cx.simulate_click(trigger.center(), Modifiers::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    assert!(
        cx.debug_bounds("wb-new-agent-pi").is_some(),
        "已安装的 Agent 应出现在下拉列表"
    );
    assert!(
        cx.debug_bounds("wb-new-agent-codex").is_none(),
        "未安装的 Agent 不该出现"
    );
}

/// 思考强度选择器只在 Agent 自报 `thought_level` 时出现；不支持时
/// 不能给用户一个永远空着的下拉。
#[gpui_kit::test]
fn effort_picker_appears_only_when_agent_reports_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        let store = view.store.as_ref().expect("测试用 store 应已打开");
        store.add_workspace(&workspace_root).expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        view.reload(cx);
        // 显式选择只在 Agent 已安装时才生效；这个用例不拉引擎，只验证渲染。
        view.agents = vec![AgentSummary {
            id: "codex".to_string(),
            name: "Codex CLI".to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        }];
        view.create_session(&workspace.id, cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("codex".to_string())
        });
        view.model_menu_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-composer-effort-slot").is_none(),
        "Agent 没报思考强度时不该出现选择器"
    );

    view.update(cx, |view, cx| {
        view.agent_options.insert(
            "codex".to_string(),
            SessionOptions {
                models: Vec::new(),
                modes: Vec::new(),
                current_mode: None,
                current_effort: None,
                efforts: vec![
                    SessionChoice {
                        id: "low".to_string(),
                        name: "Low".to_string(),
                    },
                    SessionChoice {
                        id: "high".to_string(),
                        name: "High".to_string(),
                    },
                ],
            },
        );
        view.model_menu_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-composer-effort-slot").is_some(),
        "Agent 报了 thought_level 后应在模型菜单内出现思考强度选择器"
    );
}

#[gpui_kit::test]
fn mode_menu_opens_upward_above_trigger(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        let store = view.store.as_ref().expect("测试用 store 应已打开");
        store.add_workspace(&workspace_root).expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.agents = vec![AgentSummary {
            id: "opencode".to_string(),
            name: "OpenCode".to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        }];
        view.agent_options.insert(
            "opencode".to_string(),
            SessionOptions {
                models: Vec::new(),
                modes: vec![
                    SessionChoice {
                        id: "build".to_string(),
                        name: "Build".to_string(),
                    },
                    SessionChoice {
                        id: "plan".to_string(),
                        name: "Plan".to_string(),
                    },
                    SessionChoice {
                        id: "full-access".to_string(),
                        name: "Full access".to_string(),
                    },
                ],
                efforts: Vec::new(),
                current_mode: Some("build".to_string()),
                current_effort: None,
            },
        );
        view.create_session(&workspace.id, cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("opencode".to_string())
        });
        view.mode_menu_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let trigger = cx
        .debug_bounds("wb-composer-mode-trigger")
        .expect("模式触发器应存在");
    let panel = cx
        .debug_bounds("wb-composer-mode-panel")
        .expect("模式浮层应已展开");
    assert!(
        panel.bottom() <= trigger.top() + px(1.0),
        "模式浮层应向上展开在按钮上方：panel {panel:?} trigger {trigger:?}"
    );
}

#[test]
fn mode_look_maps_known_modes_to_kettu_glyphs() {
    assert_eq!(mode_look(None), ModeLook::Asks);
    assert_eq!(mode_look(Some("default")), ModeLook::Asks);
    assert_eq!(mode_look(Some("ask")), ModeLook::Asks);
    assert_eq!(mode_look(Some("read-only")), ModeLook::Asks);
    assert_eq!(mode_look(Some("custom-mode")), ModeLook::Asks);
    assert_eq!(mode_look(Some("build")), ModeLook::Edits);
    assert_eq!(mode_look(Some("acceptEdits")), ModeLook::Edits);
    assert_eq!(mode_look(Some("workspace-write")), ModeLook::Edits);
    assert_eq!(mode_look(Some("plan")), ModeLook::Plan);
    assert_eq!(mode_look(Some("auto")), ModeLook::Auto);
    assert_eq!(mode_look(Some("agent")), ModeLook::Auto);
    assert_eq!(mode_look(Some("full-access")), ModeLook::Full);
    assert_eq!(mode_look(Some("danger-full-access")), ModeLook::Full);
    assert_eq!(mode_look(Some("danger-full-access-ask")), ModeLook::Full);
    assert_eq!(mode_look(Some("bypassPermissions")), ModeLook::Full);
}

#[test]
fn split_model_trigger_parts_extracts_provider_name_and_detail() {
    assert_eq!(
        split_model_trigger_parts(
            Some("magpie/opencode-go/deepseek-v4.1-flash"),
            "magpie / DeepSeek V4.1 Flash · OpenCode Go"
        ),
        ModelTriggerParts {
            provider: Some("magpie"),
            name: "DeepSeek V4.1 Flash",
            detail: Some("OpenCode Go"),
        }
    );
    assert_eq!(
        split_model_trigger_parts(
            Some("magpie/opencode-go/deepseek-v4.1-flash"),
            "magpie/opencode-go/deepseek-v4.1-flash"
        ),
        ModelTriggerParts {
            provider: Some("magpie"),
            name: "opencode-go/deepseek-v4.1-flash",
            detail: None,
        }
    );
    assert_eq!(
        split_model_trigger_parts(Some("magpie/deepseek-flash"), "DeepSeek Flash"),
        ModelTriggerParts {
            provider: Some("magpie"),
            name: "DeepSeek Flash",
            detail: None,
        }
    );
    assert_eq!(
        split_model_trigger_parts(Some("claude-sonnet-4-6"), "Claude Sonnet 4.6"),
        ModelTriggerParts {
            provider: None,
            name: "Claude Sonnet 4.6",
            detail: None,
        }
    );
    assert_eq!(
        split_model_trigger_parts(None, "默认模型"),
        ModelTriggerParts {
            provider: None,
            name: "默认模型",
            detail: None,
        }
    );
}

/// 新建会话的第一帧就是新建对话页：`create_session` 直接把空对话标成
/// 已加载，不等 `LoadHistory` 那一趟往返。
#[gpui_kit::test]
fn create_session_shows_hero_on_first_frame(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        let store = view.store.as_ref().expect("测试用 store 应已打开");
        store.add_workspace(&workspace_root).expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("新会话已是当前会话")
    });
    // 草稿会话只是在内存里：左栏列表和 SQLite 都不该出现空会话。
    let node = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")[0].clone()
    });
    assert!(
        node.sessions.is_empty(),
        "没发消息的新会话不该落库：{:?}",
        node.sessions.iter().map(|s| &s.id).collect::<Vec<_>>()
    );
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    cx.update(|_, cx| {
        let chat = view.read(cx).chats.get(&session_id).expect("会话已入表");
        assert!(chat.loaded && chat.blocks.is_empty(), "新会话应是空对话");
    });
    assert!(
        cx.debug_bounds("wb-chat-new").is_some(),
        "新建会话首帧没有走新建对话页"
    );
    assert!(cx.debug_bounds("wb-chat").is_none());
    assert!(cx.debug_bounds("wb-composer").is_some());

    // 第一次发送（这里直接触发落库步骤）才写进库，且 id 保持同一份。
    view.update(cx, |view, cx| view.flush_draft_session(cx));
    let node = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")[0].clone()
    });
    assert_eq!(node.sessions.len(), 1, "发送后会话应落库");
    assert_eq!(node.sessions[0].id, session_id, "落库沿用草稿 id");
}

/// 侧栏顶部的新建会话入口：没有选中工作区时什么都不做；
/// 选中后得到一个不落库的草稿。
#[gpui_kit::test]
fn new_session_action_starts_a_draft(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    // 没有工作区时点了也不该凭空造会话。
    view.update(cx, |view, cx| view.new_session_in_active_workspace(cx));
    view.update(cx, |view, _| assert!(view.active_session.is_none()));

    view.update(cx, |view, cx| {
        view.reload(cx);
        view.select_workspace(workspace.id.clone(), cx);
    });
    view.update(cx, |view, cx| view.new_session_in_active_workspace(cx));
    // 引擎状态事件会顺手重读列表；草稿不在 nodes 里，不能被当成失效选择删掉。
    view.update(cx, |view, cx| view.reload(cx));
    view.update(cx, |view, _| {
        assert!(
            view.draft_session.is_some() && view.active_session.is_some(),
            "重读列表不该清掉草稿会话"
        );
    });
    let node = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")[0].clone()
    });
    assert!(node.sessions.is_empty(), "草稿会话不该落库");
    view.update(cx, |view, _| {
        assert!(view.active_session.is_some(), "点新建后应有当前会话");
        assert!(view.draft_session.is_some(), "当前会话应是草稿");
    });
}

/// Bot / 定时任务共用的启动入口：设置 Agent 预设、新建草稿、填 Composer 并发送。
#[gpui_kit::test]
fn launch_session_with_agent_and_prompt_sets_preset_and_sends(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state.clone(), None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    // 没有活动工作区：不创建会话，也不假装发送成功。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            assert!(!view.launch_session_with_agent_and_prompt(
                "bot-test-agent",
                "开场提示词",
                window,
                cx,
            ));
            assert!(view.active_session.is_none());
        });
    });

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.select_workspace(workspace.id.clone(), cx);
    });

    let launched = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.launch_session_with_agent_and_prompt(
                "bot-test-agent",
                "  整理今天的改动  ",
                window,
                cx,
            )
        })
    });
    assert!(launched, "有工作区时应成功启动并发送");

    let session_id = view
        .read_with(cx, |view, _| view.active_session.clone())
        .expect("启动后应有活动会话");
    view.read_with(cx, |view, cx| {
        let chat = view.chats.get(&session_id).expect("会话已入表");
        assert!(
            chat.blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "整理今天的改动")),
            "开场提示词应进入对话流"
        );
        assert_eq!(chat.status, SessionStatus::Running);
        assert!(
            view.composer_state(cx).read(cx).value().is_empty(),
            "发送后 Composer 应清空"
        );
    });
    assert_eq!(
        app_state.read_with(cx, |state, _| {
            state.workbench().composer_agent_id.clone()
        }),
        Some("bot-test-agent".to_string()),
        "应把 Bot 的 Agent 预设写进 Composer 偏好"
    );
    let node = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")[0].clone()
    });
    assert_eq!(node.sessions.len(), 1, "发送后草稿会话应落库");
}

/// 回归：贴底 Composer 里已有未发送草稿时，启动 Bot / 定时任务提示词仍应
/// 判定为已发送，并让调度器记录 `last_run_ms`（否则任务每 30 秒重复触发）。
#[gpui_kit::test]
fn launch_with_draft_in_bottom_composer_reports_sent_and_records_run(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.select_workspace(workspace.id.clone(), cx);
    });

    // 贴底 Composer 里留一段未发送草稿：旧实现发送后重新取 composer_state
    // 会拿到它，误判为「提示词没发出去」。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("未发送的草稿".to_string(), window, cx);
            });
        });
    });

    let now_ms = 1_767_225_600_000;
    let routine = Routine {
        id: "r-regression".to_string(),
        name: "回归".to_string(),
        prompt: "整理今天的改动".to_string(),
        schedule: RoutineSchedule::Every { minutes: 5 },
        enabled: true,
        last_run_ms: None,
        created_at_ms: now_ms - 10 * 60_000,
        updated_at_ms: now_ms - 10 * 60_000,
        ..Routine::default()
    };
    let mut list = RoutineList {
        routines: vec![routine],
        ..RoutineList::default()
    };
    let due = list.due_routines(now_ms);
    assert_eq!(due.len(), 1, "回归任务应到期");

    let recorded = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            routines_scheduler::record_launched(&mut list, &due, now_ms, |routine| {
                view.launch_session_with_agent_and_prompt(
                    &routine.agent_preset,
                    &routine.prompt,
                    window,
                    cx,
                )
            })
        })
    });
    assert!(recorded, "提示词已发送时应记录 last_run_ms");
    assert_eq!(
        list.get("r-regression")
            .and_then(|routine| routine.last_run_ms),
        Some(now_ms),
        "成功启动后应写入 last_run_ms，避免 30 秒后重复触发"
    );

    let session_id = view
        .read_with(cx, |view, _| view.active_session.clone())
        .expect("启动后应有活动会话");
    view.read_with(cx, |view, cx| {
        let chat = view.chats.get(&session_id).expect("会话已入表");
        assert!(
            chat.blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "整理今天的改动")),
            "定时任务提示词应进入对话流"
        );
        assert_eq!(
            view.composer.read(cx).value().to_string(),
            "未发送的草稿",
            "贴底 Composer 的草稿不应被定时任务清掉"
        );
    });
}

/// 重启后配置里记着的草稿 id 不在库里：按原 id 重建草稿，页面保持
/// 新建对话，而不是退回「还没有会话」。
#[gpui_kit::test]
fn remembers_draft_session_across_restart(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        // 造一个「上次退出时选中的是草稿」的状态：库里没有这一行。
        view.active_workspace = Some(workspace.id.clone());
        view.active_session = Some("draft-from-last-run".to_string());
        view.draft_session = None;
        view.reload(cx);
    });
    view.update(cx, |view, _| {
        let draft = view.draft_session.as_ref().expect("草稿应按原 id 重建");
        assert_eq!(draft.id, "draft-from-last-run");
        assert_eq!(view.active_session.as_deref(), Some(draft.id.as_str()));
        assert!(view.chats[&draft.id].loaded, "重建的草稿应直接走新建对话页");
    });
    let node = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")[0].clone()
    });
    assert!(node.sessions.is_empty(), "重建草稿不该写库");
}

/// 配置里没记任何会话（旧版本清空过 / 首次进入空工作区）：直接进
/// 新建对话页，而不是「还没有会话」的空页。
#[gpui_kit::test]
fn empty_workspace_opens_on_new_conversation(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("cicada");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        view.active_workspace = Some(workspace.id.clone());
        view.active_session = None;
        view.draft_session = None;
        view.reload(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    view.update(cx, |view, _| {
        assert!(view.draft_session.is_some(), "空工作区应自动开草稿");
    });
    assert!(
        cx.debug_bounds("wb-chat-new").is_some(),
        "空工作区的主区应直接是新建对话页"
    );
    assert!(
        cx.debug_bounds("wb-body-new").is_none(),
        "不该再出现空会话页"
    );
}

#[gpui_kit::test]
fn chat_width_modes_switch_between_fixed_and_full(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state.clone(), None, window, cx));
    cx.simulate_resize(size(px(1200.), px(900.)));

    let workspace_root = dir.path().join("narrow");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("narrow", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "窄列");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.blocks.push(Block::User {
        text: "你好".to_string(),
        message_id: None,
        created_at: None,
    });
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id, chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let chat_box = cx.debug_bounds("wb-chat").expect("wb-chat");
    let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
    // 默认档：固定 880px，相对内容区（大纲留白 46px / 右留白 18px）居中（差值不超过 1px）。
    assert!(
        composer.size.width <= px(881.),
        "默认档对话列宽 {} 超过 880",
        composer.size.width
    );
    let left_gap = composer.left() - chat_box.left();
    let right_gap = chat_box.right() - composer.right();
    // 大纲轨常驻时左侧比右侧多预留 28px（46px - 18px），扣除后再核对对称性。
    let gutter_delta = px(46. - 18.);
    assert!(
        (left_gap - right_gap - gutter_delta).abs() <= px(1.)
            || (left_gap - right_gap).abs() <= px(1.),
        "默认档对话列未居中：左 {left_gap:?} / 右 {right_gap:?}"
    );

    // 全宽档：铺满主区。
    app_state.update(cx, |state, cx| {
        state.set_chat_settings(
            melody_core::ChatSettings {
                full_width: true,
                thinking_expanded: false,
                tool_expanded: false,
                ..Default::default()
            },
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let chat_box = cx.debug_bounds("wb-chat").expect("wb-chat");
    let composer = cx.debug_bounds("wb-composer").expect("wb-composer");
    assert!(
        composer.size.width > px(881.),
        "全宽档仍被限制在 {}",
        composer.size.width
    );
    // 全宽档铺满左右留白（大纲轨常驻时左侧 46px + 右侧 18px = 64px）。
    let expected_full = chat_box.size.width - px(46. + 18.);
    assert!(
        (composer.size.width - expected_full).abs() <= px(2.)
            || (composer.size.width - chat_box.size.width).abs() <= px(2.),
        "全宽档没有铺满主区：列 {:?} / 主区 {:?}",
        composer.size.width,
        chat_box.size.width
    );
}

#[gpui_kit::test]
fn agents_settings_page_renders_custom_agents(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let store = ConfigStore::new(dir.path().join("config"));
    let mut config = AppConfig::default();
    config.agents.custom.push(CustomAgentConfig {
        id: "my-agent".to_string(),
        name: "我的 Agent".to_string(),
        description: "测试用".to_string(),
        command: "my-agent".to_string(),
        args: vec!["--acp".to_string()],
        env: Default::default(),
    });
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, config)));
    cx.update(|cx| {
        app_state.update(cx, |state, cx| {
            state.set_agent_catalog(
                vec![AgentSummary {
                    id: "claude-code".to_string(),
                    name: "Claude Code".to_string(),
                    description: "内置 ACP Agent".to_string(),
                    installed: true,
                    version: Some("1.2.3".to_string()),
                    managed_version: None,
                    acp: AgentAcpState::Unavailable,
                    acp_note: Some("握手超时：缺少适配器".to_string()),
                    install_hint: Some("npx: @zed-industries/claude-code-acp".to_string()),
                    distribution: Some(AgentDistribution {
                        kind: "npx".to_string(),
                        package: "@zed-industries/claude-code-acp".to_string(),
                        pinned_version: None,
                    }),
                }],
                cx,
            );
        });
    });
    let (_page, cx) = cx.add_window_view(|window, cx| {
        crate::settings::agents_page::AgentsPage::new(app_state, window, cx)
    });
    cx.simulate_resize(size(px(900.), px(700.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let page = cx.debug_bounds("agents-page").expect("Agent 页根节点缺失");
    assert!(
        page.size.width > px(600.) && page.size.height > px(100.),
        "Agent 页没有铺开：{:?}",
        page.size
    );
}

/// 探测结果必须回写 Agent 目录：设置页读的是 `AppState` 的目录快照，
/// 只更新下拉选项会让状态永远停在「ACP 未探测」。
#[gpui_kit::test]
fn probe_results_reach_the_agent_catalog(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state.clone(), None, window, cx));

    let agent = AgentSummary {
        id: "claude-code".to_string(),
        name: "Claude Code".to_string(),
        description: String::new(),
        installed: true,
        version: None,
        managed_version: None,
        acp: AgentAcpState::Unknown,
        acp_note: None,
        install_hint: None,
        distribution: None,
    };
    view.update(cx, |view, cx| {
        view.agents = vec![agent.clone()];
        view.apply_engine_events(
            vec![EngineEvent::AgentProbe {
                agent_id: "claude-code".to_string(),
                ready: true,
                models: Vec::new(),
                modes: Vec::new(),
                efforts: Vec::new(),
                current_mode: None,
                current_effort: None,
                error: None,
            }],
            cx,
        );
    });
    let catalog = cx.update(|_, cx| app_state.read(cx).agent_catalog().to_vec());
    assert_eq!(catalog[0].acp, AgentAcpState::Ready);
    assert_eq!(catalog[0].acp_note, None);

    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::AgentProbe {
                agent_id: "claude-code".to_string(),
                ready: false,
                models: Vec::new(),
                modes: Vec::new(),
                efforts: Vec::new(),
                current_mode: None,
                current_effort: None,
                error: Some("握手超时".to_string()),
            }],
            cx,
        );
    });
    let catalog = cx.update(|_, cx| app_state.read(cx).agent_catalog().to_vec());
    assert_eq!(catalog[0].acp, AgentAcpState::Unavailable);
    assert_eq!(catalog[0].acp_note.as_deref(), Some("握手超时"));
}

#[gpui_kit::test]
fn plan_panel_and_slash_commands_render_and_accept(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("你好".to_string());
    chat.set_plan(vec![
        melody_engine::PlanEntryView {
            content: "读代码".to_string(),
            status: "completed".to_string(),
        },
        melody_engine::PlanEntryView {
            content: "改代码".to_string(),
            status: "in_progress".to_string(),
        },
    ]);
    chat.set_commands(vec![
        melody_engine::CommandView {
            name: "review".to_string(),
            description: "审查当前改动".to_string(),
            input_hint: Some("[paths]".to_string()),
        },
        melody_engine::CommandView {
            name: "init".to_string(),
            description: "初始化项目".to_string(),
            input_hint: None,
        },
    ]);
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    // 输入 `/re`：命令浮层应出现。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("/re".to_string(), window, cx);
                state.set_cursor_position(
                    gpui_kit::component::input::Position::new(0, 3),
                    window,
                    cx,
                );
            });
            view.refresh_slash_state(cx);
            assert!(view.slash_open, "查询 `/re` 后浮层状态未打开");
            assert_eq!(view.slash_candidates(cx).len(), 1, "命令候选数量不对");
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert!(cx.debug_bounds("wb-plan-slot").is_some(), "计划面板未渲染");
    assert!(cx.debug_bounds("wb-plan-row-0").is_some(), "计划条目未渲染");
    assert!(
        cx.debug_bounds("wb-slash-popover").is_some(),
        "斜杠命令浮层未渲染"
    );

    // 回车确认第一项：输入框换成 `/review `。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.accept_slash(0, window, cx));
    });
    let value = view.update(cx, |view, cx| view.composer.read(cx).value().to_string());
    assert_eq!(value, "/review ");
    let slash_open = cx.update(|_, cx| view.read(cx).slash_open);
    assert!(!slash_open);

    // 折叠计划：条目从布局里消失，标题仍在。
    view.update(cx, |view, cx| {
        if let Some(chat) = view.chats.get_mut(&session_id) {
            chat.toggle_plan();
        }
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-plan").is_some(), "折叠后标题应保留");
    assert!(
        cx.debug_bounds("wb-plan-row-0").is_none(),
        "折叠后不应再布局计划条目"
    );
}

#[gpui_kit::test]
fn harness_button_opens_right_panel_and_composer_drops_agent_picker(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("你好".to_string());
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id, chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // 左下角的插件入口与 Agent 选择器已经移除。
    assert!(cx.debug_bounds("wb-composer-mcp-trigger").is_none());
    assert!(cx.debug_bounds("wb-composer-agent").is_none());

    view.update(cx, |view, cx| view.toggle_harness_panel(cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let panel = cx
        .debug_bounds("wb-harness-panel")
        .expect("Harness 面板未打开");
    assert!(
        (panel.size.width - px(380.0)).abs() <= px(1.0),
        "Harness 面板宽度 {} 不是 380",
        panel.size.width
    );
    assert!(
        (panel.right() - px(WINDOW_W)).abs() <= px(1.0),
        "Harness 面板没有贴住右边缘：{panel:?}"
    );
    assert!(
        cx.debug_bounds("agents-page").is_some(),
        "Harness 面板里没有 Agent 管理页"
    );
    let composer = cx.debug_bounds("wb-composer").expect("Composer 应保留");
    assert!(
        composer.right() <= panel.left() + px(1.0),
        "Composer 与 Harness 面板重叠：composer {composer:?} panel {panel:?}"
    );
}

#[gpui_kit::test]
fn harness_panel_opens_without_workspace(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    view.update(cx, |view, cx| view.toggle_harness_panel(cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let panel = cx
        .debug_bounds("wb-harness-panel")
        .expect("Harness 面板未打开");
    assert!(
        (panel.right() - px(WINDOW_W)).abs() <= px(1.0),
        "没有工作区时 Harness 面板被挤出窗口：{panel:?}"
    );
}

/// 顶栏对齐 Kettu：移除多余按钮后，看板 / 文件可开关右侧面板分页，设置可实时控制显隐。
#[gpui_kit::test]
fn header_tools_match_kettu_and_respect_settings(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state.clone(), None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // 默认无多余按钮，仅显示 看板 / 文件 / 显示侧边面板。
    for removed in [
        "wb-header-new-session",
        "wb-refresh",
        "wb-harness-toggle",
        "wb-header-split",
        "wb-header-split-close",
        "wb-header-terminal",
    ] {
        assert!(
            cx.debug_bounds(removed).is_none(),
            "多余顶栏按钮 {removed} 应已移除"
        );
    }
    let board = cx
        .debug_bounds("wb-header-board")
        .expect("顶栏应显示看板按钮");
    assert!(
        cx.debug_bounds("wb-header-files").is_some(),
        "顶栏应显示文件按钮"
    );
    assert!(
        cx.debug_bounds("wb-header-context-panel").is_some(),
        "右栏收起时应显示侧边面板按钮"
    );

    // 点击看板展开悬浮看板，无顶栏标签栏时仍保留侧边面板开关（对齐 Kettu `header-tools.tsx`）。
    cx.simulate_click(board.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.context_panel_open()
            && view.context_panel.tab == ContextTab::Board),
        "点击看板应展开右栏并切到看板分页"
    );
    assert!(
        cx.debug_bounds("wb-header-context-panel").is_some(),
        "悬浮看板无自带关闭键，顶栏侧边面板开关应保留"
    );

    // 点击文件切换到停靠 Files 侧栏，此时顶栏侧边面板开关移至标签栏最右而隐藏。
    let files = cx
        .debug_bounds("wb-header-files")
        .expect("顶栏应显示文件按钮");
    cx.simulate_click(files.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.context_panel_open()
            && view.context_panel.tab == ContextTab::Files),
        "点击文件应切到文件分页"
    );
    assert!(
        cx.debug_bounds("wb-header-context-panel").is_none(),
        "停靠侧栏展开后顶栏侧边面板开关应隐藏"
    );

    // 再次点击文件收起右栏，顶栏侧边面板开关恢复。
    let files = cx
        .debug_bounds("wb-header-files")
        .expect("顶栏应显示文件按钮");
    cx.simulate_click(files.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| !view.context_panel_open()),
        "再次点击当前激活按钮应收起右栏"
    );
    assert!(
        cx.debug_bounds("wb-header-context-panel").is_some(),
        "右栏收起后应恢复侧边面板按钮"
    );

    // 在设置中关闭「看板」后，顶栏实时隐藏该按钮。
    cx.update(|_, cx| {
        app_state.update(cx, |state, cx| {
            let mut next = state.workbench().clone();
            next.set_header_tool_visible(melody_core::WorkbenchHeaderTool::Board, false);
            state.set_workbench(next, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-header-board").is_none(),
        "设置关闭看板后顶栏应隐藏看板按钮"
    );
    assert!(
        cx.debug_bounds("wb-header-files").is_some(),
        "未关闭的文件按钮仍应显示"
    );

    // 点击侧聊按钮打开右下角独立 Side Chat 浮窗。
    let side_chat_btn = cx
        .debug_bounds("wb-header-side-chat")
        .expect("顶栏应显示侧聊按钮");
    cx.simulate_click(side_chat_btn.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-side-chat-window").is_some(),
        "点击侧聊按钮应打开右下角浮窗"
    );
    // 没有 Swarm 快照时顶栏不显示 Swarm 按钮。
    assert!(
        cx.debug_bounds("wb-header-swarm").is_none(),
        "无 Swarm 快照时不应显示 Swarm 按钮"
    );
    // 注入真实工作区、会话与快照后顶栏条件显示 Swarm，点击可展开到协作分页。
    view.update(cx, |view, cx| {
        let ws = agents_db::Workspace::new("swarm-ws", dir.path().to_string_lossy());
        let session = agents_db::Session::new(ws.id.clone(), "claude-code", "协作测试");
        let sid = session.id.clone();
        view.nodes = vec![WorkspaceNode {
            workspace: ws.clone(),
            sessions: vec![session],
        }];
        view.active_workspace = Some(ws.id);
        view.active_session = Some(sid.clone());
        view.swarm_ui.snapshots.insert(
            sid.clone(),
            melody_core::swarm::SwarmSnapshot {
                swarm_id: sid,
                title: "协作测试".to_string(),
                status: melody_core::swarm::SwarmStatus::Active,
                created_at: None,
                source: melody_core::swarm::SwarmSource::Local,
                members: vec![melody_core::swarm::SwarmMember {
                    name: "worker-1".to_string(),
                    conversation_id: "c1".to_string(),
                    session_id: None,
                    role: melody_core::swarm::SwarmMemberRole::Worker,
                    state: melody_core::swarm::SwarmMemberState::Working,
                    quota_paused: false,
                    model: None,
                    workspace_mode: melody_core::swarm::SwarmWorkspaceMode::Inherit,
                    channels: vec!["general".to_string()],
                    last_read_seq: 0,
                    last_post_seq: 1,
                    summary: None,
                }],
                posts: vec![melody_core::swarm::SwarmPost {
                    seq: 1,
                    agent: "worker-1".to_string(),
                    text: "hello **world** #1 @worker-1".to_string(),
                    time: "01:00".to_string(),
                    kind: melody_core::swarm::SwarmPostKind::Normal,
                    channel: "general".to_string(),
                    mentions: vec!["worker-1".to_string()],
                    refs: vec![1],
                }],
                channels: vec!["general".to_string()],
                overview: melody_core::swarm::SwarmOverview::default(),
            },
        );
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let swarm_btn = cx
        .debug_bounds("wb-header-swarm")
        .expect("存在 Swarm 快照时顶栏应显示 Swarm 按钮");
    cx.simulate_click(swarm_btn.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.context_panel_open()
            && view.context_panel.tab == ContextTab::Swarm),
        "点击 Swarm 按钮应展开协作分页"
    );
    assert!(
        cx.debug_bounds("wb-swarm-pane").is_some(),
        "协作分页应渲染 Swarm 消息板"
    );
    // 已有侧聊历史时，点击顶栏侧聊按钮应弹出历史菜单。
    view.update(cx, |view, cx| {
        if let Some(sid) = view.active_session.clone() {
            view.side_chat_ui.open = false;
            view.side_chat_ui.entries.insert(
                sid.clone(),
                vec![melody_core::side_chat::SideChatEntry {
                    id: "sc-h1".to_string(),
                    session_id: sid,
                    question: "历史侧聊问题".to_string(),
                    quote: None,
                    agent_id: "claude-code".to_string(),
                    model: None,
                    answered_model: None,
                    effort: None,
                    route: melody_core::side_chat::SideChatRoute::Hidden,
                    status: melody_core::side_chat::SideChatStatus::Answered,
                    answer: "已回答".to_string(),
                    steps: Vec::new(),
                    steers: Vec::new(),
                    saw: None,
                    error: None,
                    asked_at: 1,
                    answered_at: Some(2),
                }],
            );
            cx.notify();
        }
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let side_chat_btn = cx
        .debug_bounds("wb-header-side-chat")
        .expect("顶栏应显示侧聊按钮");
    cx.simulate_click(side_chat_btn.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-side-chat-menu").is_some(),
        "已有侧聊历史时点击侧聊按钮应弹出历史菜单"
    );
}

#[gpui_kit::test]
fn chat_settings_page_renders_width_and_toggles(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let store = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(store, AppConfig::default())));
    let (_page, cx) = cx.add_window_view(|window, cx| {
        crate::settings::chat_page::ChatPage::new(app_state, window, cx)
    });
    cx.simulate_resize(size(px(900.), px(700.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let page = cx.debug_bounds("chat-page").expect("对话页根节点缺失");
    assert!(
        page.size.width > px(600.) && page.size.height > px(100.),
        "对话页没有铺开：{:?}",
        page.size
    );
}
/// Kettu 首页的问候语与档位段控：默认显示「对话」，切到「工作流」出现说明，
/// 切回「对话」说明消失。
#[gpui_kit::test]
fn home_greeting_and_mode_toggle(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "新会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id, chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert_eq!(HOME_GREETING, "你好，我是 Melody");
    let greeting = cx.debug_bounds("wb-home-greeting").expect("问候语未渲染");
    assert!(greeting.size.width > px(0.), "问候语宽度为 0");
    let chat_segment = cx.debug_bounds("wb-home-mode-chat").expect("对话段");
    let workflow_segment = cx.debug_bounds("wb-home-mode-workflow").expect("工作流段");
    assert!(
        chat_segment.center().x < workflow_segment.center().x,
        "段控顺序应为 对话 → 工作流"
    );
    assert!(
        cx.debug_bounds("wb-workflow-card").is_none(),
        "对话档不该出现工作流发起卡"
    );

    cx.simulate_click(workflow_segment.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.home.mode()),
        HomeMode::Workflow
    );
    assert!(
        cx.debug_bounds("wb-workflow-card").is_some(),
        "切到工作流后应出现真实发起卡"
    );
    assert!(
        cx.debug_bounds("wb-workflow-picker").is_some(),
        "发起卡应带工作流选择器"
    );
    assert!(
        cx.debug_bounds("wb-workflow-step-0").is_some(),
        "发起卡应列出步骤蓝图"
    );
    assert!(
        cx.debug_bounds("wb-workflow-start").is_some(),
        "发起卡应带开始按钮"
    );

    let chat_segment = cx.debug_bounds("wb-home-mode-chat").expect("对话段");
    cx.simulate_click(chat_segment.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.home.mode()),
        HomeMode::Chat
    );
    assert!(
        cx.debug_bounds("wb-workflow-card").is_none(),
        "切回对话后发起卡应消失"
    );
}

/// 首页草稿输入的首条消息：send_prompt 清空首页输入、把用户消息推进对话流，
/// 并把草稿会话落库。引擎侧用一个不存在的 Agent，避免测试真的拉起子进程。
#[gpui_kit::test]
fn home_first_prompt_is_cleared_and_sent_through_send_prompt(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.agents = vec![AgentSummary {
            id: "home-handoff-test-agent".to_string(),
            name: "Home Handoff Test".to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        }];
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("home-handoff-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });

    // 草稿会话的输入走首页的 home_composer。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.home_composer.update(cx, |state, cx| {
                state.set_value("帮我整理首页测试".to_string(), window, cx);
            });
        });
    });
    let draft_text = view.read_with(cx, |view, cx| {
        view.composer_state(cx).read(cx).value().to_string()
    });
    assert_eq!(draft_text, "帮我整理首页测试");

    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.send_prompt(window, cx));
    });

    let home_value = view.read_with(cx, |view, cx| {
        view.home_composer.read(cx).value().to_string()
    });
    assert!(
        home_value.is_empty(),
        "发送后首页输入应清空，实际 {home_value:?}"
    );
    view.update(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话已入表");
        assert!(
            chat.blocks.iter().any(
                |block| matches!(block, Block::User { text, .. } if text == "帮我整理首页测试")
            ),
            "首条消息没有进入对话流"
        );
        assert_eq!(chat.status, SessionStatus::Running);
    });
    let node = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")[0].clone()
    });
    assert_eq!(node.sessions.len(), 1, "首条消息后草稿应落库");
    assert_eq!(node.sessions[0].id, session_id, "落库沿用草稿 id");
}

/// 运行中按 Enter 不再丢弃：第二条消息入队（含文本与空附件），输入清空、
/// 不产生幻影用户消息，本轮结束由 `TurnFinished` 派发。
#[gpui_kit::test]
fn send_prompt_while_running_enqueues_instead_of_dropping(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        // 不存在的 Agent：引擎侧不会真的拉起子进程。
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("queue-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });

    // 第一条：首页输入框发送 → 会话 Running。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.home_composer.update(cx, |state, cx| {
                state.set_value("第一条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running)
    );

    // 第二条：运行中再发 → 入队，输入清空，对话流不新增用户消息。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("第二条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    let queued_len = view.read_with(cx, |view, _| {
        view.queued
            .get(&session_id)
            .map(std::collections::VecDeque::len)
            .unwrap_or(0)
    });
    assert_eq!(queued_len, 1, "运行中第二条应入队");
    let queued_text = view.read_with(cx, |view, _| {
        view.queued
            .get(&session_id)
            .and_then(|queue| queue.front())
            .map(|prompt| prompt.text.clone())
    });
    assert_eq!(queued_text.as_deref(), Some("第二条"));
    let composer_text = view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string());
    assert!(
        composer_text.is_empty(),
        "入队后输入应清空：{composer_text:?}"
    );
    let blocks = view.read_with(cx, |view, _| view.chats[&session_id].blocks.len());
    assert_eq!(blocks, 1, "入队不得产生幻影用户消息");
}

/// 动效开启 + 窗口在前台时渲染首页：StarLine 的零延迟粒子不能产生零时长动画
/// （gpui-pre 的 `elapsed / duration` 会算出 NaN 并触发 `debug_assert`）。
#[gpui_kit::test]
fn home_renders_with_motion_enabled_and_active_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    // 激活测试窗口：动效只看 `reduce_motion`，窗口失焦/激活不重建动画 wrapper、不重播。
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.window_active),
        "测试窗口应已激活"
    );
    assert!(
        !view.read_with(cx, |view, cx| view.app_state.read(cx).reduce_motion()),
        "默认不减弱动效"
    );

    let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![draft.clone()],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(draft.id.clone());
        view.chats.insert(draft.id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-starline").is_some(), "StarLine 应渲染");
    assert!(cx.debug_bounds("wb-home-greeting").is_some());

    // 每换一个首页草稿会话都会推进入场代次，动画 id 重新起跑：多画几轮覆盖
    // 「首帧 elapsed == 0」的零时长路径。
    for index in 0..8 {
        let session_id = format!("motion-draft-{index}");
        let mut chat = ChatState::new();
        chat.loaded = true;
        let sid = session_id.clone();
        view.update(cx, |view, cx| {
            view.active_session = Some(sid.clone());
            view.chats.insert(sid, chat);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("wb-starline").is_some(),
            "第 {index} 轮 StarLine 应渲染"
        );
    }
}

/// 排队消息的触发点（Kettu `queuePaused` 语义）：
/// - 正常回合结束：引擎同一批里的 `TurnFinished` + `Status Idle` 之后自动发队首，
///   状态保持 Running（不被随后的 `Status Idle` 覆盖回 Idle）；
/// - 失败回合（`Error` + `Status Error`）：暂停队列，不自动发，点「继续发送」才发；
/// - 用户 Stop（`cancel_turn`）后引擎的 `TurnFinished` + `Status Idle` 也不自动开下一轮。
#[gpui_kit::test]
fn queued_prompt_dispatches_on_status_idle_and_pauses_on_error(cx: &mut TestAppContext) {
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        // 不存在的 Agent：引擎侧不会真的拉起子进程。
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("queue-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });
    let queued_len = |cx: &mut VisualTestContext, session_id: &str| -> usize {
        view.read_with(cx, |view, _| {
            view.queued
                .get(session_id)
                .map(std::collections::VecDeque::len)
                .unwrap_or(0)
        })
    };
    let user_blocks = |cx: &mut VisualTestContext, session_id: &str, text: &str| -> usize {
        view.read_with(cx, |view, _| {
            view.chats[session_id]
                .blocks
                .iter()
                .filter(|block| matches!(block, Block::User { text: t, .. } if t == text))
                .count()
        })
    };

    // 第一条直发 → Running；第二条运行中入队。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.home_composer.update(cx, |state, cx| {
                state.set_value("第一条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("第二条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    assert_eq!(queued_len(cx, &session_id), 1);

    // 引擎同一批：TurnFinished 紧跟 Status Idle → 队首自动发出，状态保持 Running。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    assert_eq!(queued_len(cx, &session_id), 0, "队首应已发出");
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running),
        "Status Idle 不得把刚置的 Running 覆盖回 Idle"
    );
    assert_eq!(user_blocks(cx, &session_id, "第二条"), 1);

    // 第三条入队后失败回合（Error + Status Error）→ 暂停，不自动发。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("第三条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    assert_eq!(queued_len(cx, &session_id), 1);
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::Error {
                    session_id: sid.clone(),
                    message: "boom".to_string(),
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Error,
                    error: Some("boom".to_string()),
                },
            ],
            cx,
        );
    });
    assert_eq!(queued_len(cx, &session_id), 1, "失败回合不得自动发送队首");
    assert!(
        view.read_with(cx, |view, _| view.queued_paused.contains(&session_id)),
        "失败回合应暂停队列"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Error)
    );

    // 点「继续发送」：解除暂停并发出队首。
    view.update(cx, |view, cx| view.resume_queued(&session_id, cx));
    assert_eq!(queued_len(cx, &session_id), 0, "继续发送后队首应发出");
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running)
    );
    assert_eq!(user_blocks(cx, &session_id, "第三条"), 1);

    // 第四条入队后用户 Stop：引擎的 TurnFinished + Status Idle 不得自动开下一轮。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("第四条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    assert_eq!(queued_len(cx, &session_id), 1);
    view.update(cx, |view, cx| view.cancel_turn(cx));
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "cancelled".to_string(),
                    duration_ms: 5,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    assert_eq!(queued_len(cx, &session_id), 1, "Stop 后不得自动发送队首");
    assert!(
        view.read_with(cx, |view, _| view.queued_paused.contains(&session_id)),
        "Stop 后队列应暂停"
    );
}

/// 排队附件的落库编码 / 还原（文件与图片都走 JSON，图片字节走 base64）。
#[test]
fn queued_attachment_json_roundtrips_files_and_images() {
    use super::{
        decode_base64, decode_queued_files, decode_queued_images, encode_queued_files,
        encode_queued_images, AttachedImage,
    };

    let files = vec![AttachedFile {
        relative: "src/main.rs".to_string(),
        uri: "file:///tmp/src/main.rs".to_string(),
        mime: Some("text/x-rust".to_string()),
    }];
    let raw = encode_queued_files(&files).expect("文件附件应能编码");
    let decoded = decode_queued_files(Some(&raw));
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].relative, "src/main.rs");
    assert_eq!(decoded[0].uri, "file:///tmp/src/main.rs");
    assert_eq!(decoded[0].mime.as_deref(), Some("text/x-rust"));
    assert_eq!(encode_queued_files(&[]), None);

    let images = vec![AttachedImage {
        name: "shot.png".to_string(),
        mime: "image/png".to_string(),
        data: vec![0, 1, 2, 127, 128, 255, 64],
    }];
    let raw = encode_queued_images(&images).expect("图片附件应能编码");
    let decoded = decode_queued_images(Some(&raw));
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].name, "shot.png");
    assert_eq!(decoded[0].mime, "image/png");
    assert_eq!(decoded[0].data, images[0].data);
    assert_eq!(encode_queued_images(&[]), None);

    assert_eq!(decode_base64("Zm9v"), Some(b"foo".to_vec()));
    assert_eq!(decode_base64("!!!"), None);
    assert!(decode_queued_files(Some("not json")).is_empty());
    assert!(decode_queued_images(Some("not json")).is_empty());
}

/// 排队消息持久化：重启恢复顺序 / 附件 / 暂停态，暂停队列不自动发；
/// 未暂停队列在历史加载后且空闲时才派发；删除会话级联清掉排队行。
#[gpui_kit::test]
fn queued_prompt_persists_restores_and_skips_paused_auto_dispatch(cx: &mut TestAppContext) {
    use crate::shell::workbench::store::StoredQueuedPrompt;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        let session = view
            .store
            .as_ref()
            .expect("store")
            .create_session(&workspace.id)
            .expect("会话");
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("queue-test-agent".to_string())
        });
        view.select_session(&workspace.id, &session.id, cx);
        session.id
    });
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.engine.borrow().is_some()),
        "真实配置目录应带引擎"
    );

    let saved = vec![
        StoredQueuedPrompt {
            text: "排队一".to_string(),
            files_json: Some(
                r#"[{"relative":"src/lib.rs","uri":"file:///src/lib.rs","mime":"text/x-rust"}]"#
                    .to_string(),
            ),
            images_json: None,
        },
        StoredQueuedPrompt {
            text: "排队二".to_string(),
            files_json: None,
            images_json: None,
        },
    ];

    // 模拟上次退出时留下的「已暂停」队列。
    view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .save_queued_prompts(&session_id, &saved, true)
            .expect("写库");
    });
    // 模拟重启后的空内存状态，再从库里恢复。
    view.update(cx, |view, cx| {
        view.queued.clear();
        view.queued_paused.clear();
        view.queued_loaded.clear();
        view.queued_dispatch_pending.clear();
        view.statuses.clear();
        view.chats.clear();
        view.history_requested.clear();
        view.sent_commands.clear();
        view.restore_queued(&session_id);
        let queue = view.queued.get(&session_id).expect("恢复队列");
        let texts: Vec<&str> = queue.iter().map(|prompt| prompt.text.as_str()).collect();
        assert_eq!(texts, ["排队一", "排队二"], "恢复顺序应与保存一致");
        assert_eq!(queue[0].files.len(), 1, "文件附件应还原");
        assert_eq!(queue[0].files[0].relative, "src/lib.rs");
        assert_eq!(queue[0].files[0].mime.as_deref(), Some("text/x-rust"));
        assert!(view.queued_paused.contains(&session_id), "暂停态应恢复");
        assert!(
            !view.queued_dispatch_pending.contains(&session_id),
            "暂停队列不得登记自动派发"
        );
        cx.notify();
    });

    // 历史回填完成后也不得自动发暂停队列。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::History {
                session_id: sid.clone(),
                messages: Vec::new(),
            }],
            cx,
        );
    });
    assert_eq!(
        view.read_with(cx, |view, _| {
            view.queued
                .get(&session_id)
                .map(std::collections::VecDeque::len)
                .unwrap_or(0)
        }),
        2,
        "暂停队列在恢复后不得自动发送，应原样保留"
    );
    assert_eq!(
        view.read_with(cx, |view, _| {
            view.chats
                .get(&session_id)
                .map(|chat| {
                    chat.blocks
                        .iter()
                        .filter(
                            |block| matches!(block, Block::User { text, .. } if text == "排队一"),
                        )
                        .count()
                })
                .unwrap_or(0)
        }),
        0,
        "暂停队列不得往对话流里自动发消息"
    );

    // 用户点「继续发送」：解除暂停并发出队首，库里同步删掉已发的一条。
    view.update(cx, |view, cx| view.resume_queued(&session_id, cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running)
    );
    let remaining = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&session_id)
            .expect("读库")
    });
    assert_eq!(remaining.prompts.len(), 1, "已发队首应从库里移除");
    assert_eq!(remaining.prompts[0].text, "排队二");
    assert!(!remaining.paused);

    // 运行中再入队一条：入队路径也应写回库。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("排队三".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    let persisted = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&session_id)
            .expect("读库")
    });
    let texts: Vec<&str> = persisted
        .prompts
        .iter()
        .map(|prompt| prompt.text.as_str())
        .collect();
    assert_eq!(texts, ["排队二", "排队三"], "入队后整队顺序应写回");

    // 未暂停队列恢复：历史加载完成后、会话空闲才自动发队首。
    view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .save_queued_prompts(&session_id, &saved, false)
            .expect("写库");
        view.queued.clear();
        view.queued_paused.clear();
        view.queued_loaded.clear();
        view.queued_dispatch_pending.clear();
        view.statuses.clear();
        view.chats.clear();
        view.history_requested.clear();
        view.sent_commands.clear();
        view.restore_queued(&session_id);
        assert!(!view.queued_paused.contains(&session_id));
        assert!(
            view.queued_dispatch_pending.contains(&session_id),
            "未暂停且空闲的队列应等历史加载后派发"
        );
    });
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::History {
                session_id: sid.clone(),
                messages: Vec::new(),
            }],
            cx,
        );
    });
    assert_eq!(
        view.read_with(cx, |view, _| {
            view.chats
                .get(&session_id)
                .map(|chat| {
                    chat.blocks
                        .iter()
                        .filter(
                            |block| matches!(block, Block::User { text, .. } if text == "排队一"),
                        )
                        .count()
                })
                .unwrap_or(0)
        }),
        1,
        "未暂停队列在历史加载后应自动发出队首"
    );
    let after_dispatch = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&session_id)
            .expect("读库")
    });
    let remaining: Vec<&str> = after_dispatch
        .prompts
        .iter()
        .map(|prompt| prompt.text.as_str())
        .collect();
    assert_eq!(remaining, ["排队二"], "自动发出的队首应从库里移除");

    // 删除会话：级联删掉剩余排队行，内存缓存也清干净。
    view.update(cx, |view, cx| view.delete_session(&session_id, cx));
    view.update(cx, |view, cx| view.finalize_delete(&session_id, cx));
    assert!(view.read_with(cx, |view, _| !view.queued.contains_key(&session_id)));
    let left = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&session_id)
            .expect("读库")
    });
    assert!(left.prompts.is_empty(), "删会话必须级联清掉排队消息");
}

/// 工作流发起卡：首页 Workflow 档位渲染选择器 / 步骤蓝图 / 人工确认徽标 / 开始按钮；
/// 启动后按步骤顺序发提示词，遇闸门暂停，确认后继续，最后完成。
#[gpui_kit::test]
fn workflow_launch_card_starts_and_advances_through_approval_gate(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.home.select(HomeMode::Workflow);
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert!(
        cx.debug_bounds("wb-workflow-card").is_some(),
        "工作流发起卡应渲染"
    );
    assert!(
        cx.debug_bounds("wb-workflow-picker").is_some(),
        "应有工作流选择器"
    );
    assert!(
        cx.debug_bounds("wb-workflow-step-0").is_some(),
        "应列出步骤蓝图"
    );
    assert!(
        cx.debug_bounds("wb-workflow-gate-0").is_some(),
        "内置模板第一步带人工确认闸门"
    );
    assert!(
        cx.debug_bounds("wb-workflow-start").is_some(),
        "应有开始按钮"
    );

    let workflow = WorkflowDefinition {
        id: "test-flow".to_string(),
        name: "测试流程".to_string(),
        description: "三步测试".to_string(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "第二步".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "c".to_string(),
                name: "第三步".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    let started = view.update(cx, |view, cx| {
        view.start_workflow_run(&workflow, &session_id, cx)
    });
    assert!(started, "工作流应启动");
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行状态机已建立");
        assert_eq!(run.current_index(), 0);
        assert_eq!(run.total(), 3);
        assert!(run.is_running());
        let chat = view.chats.get(&session_id).expect("会话已入表");
        assert!(
            chat.blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 a")),
            "第一步提示词应进入对话流"
        );
        assert_eq!(chat.status, SessionStatus::Running);
    });
    let node = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")[0].clone()
    });
    assert_eq!(node.sessions.len(), 1, "启动工作流后草稿会话应落库");

    // 第一步结束（无闸门）→ 自动发第二步；同一批 Status Idle 不得把 Running 覆盖回 Idle。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.current_index(), 1);
        assert!(run.is_running());
        assert_eq!(
            run.step_state(0),
            crate::shell::workbench::workflow::WorkflowStepState::Done
        );
        assert_eq!(
            run.step_state(1),
            crate::shell::workbench::workflow::WorkflowStepState::Running
        );
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(chat
            .blocks
            .iter()
            .any(|block| matches!(block, Block::User { text, .. } if text == "执行 b")));
        assert_eq!(chat.status, SessionStatus::Running);
        assert_eq!(
            view.statuses.get(&session_id).copied(),
            Some(SessionStatus::Running)
        );
    });

    // 第二步带闸门：回合结束停在等待确认，不自动发第三步。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.current_index(), 1);
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
        );
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(
            !chat
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 c")),
            "闸门未确认前不得发下一步"
        );
        assert_eq!(chat.status, SessionStatus::Idle);
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-workflow-progress").is_some(),
        "运行中对话区应显示工作流进度条"
    );
    assert!(
        cx.debug_bounds("wb-workflow-continue").is_some(),
        "闸门应提供继续按钮"
    );
    assert!(
        cx.debug_bounds("wb-workflow-stop").is_some(),
        "运行中应提供停止按钮"
    );

    // 确认闸门 → 发第三步。
    view.update(cx, |view, cx| view.continue_workflow(cx));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.current_index(), 2);
        assert!(run.is_running());
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(chat
            .blocks
            .iter()
            .any(|block| matches!(block, Block::User { text, .. } if text == "执行 c")));
        assert_eq!(chat.status, SessionStatus::Running);
    });

    // 第三步结束 → 完成。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::Completed
        );
        assert!(!run.is_active());
    });
    view.update(cx, |view, cx| view.dismiss_workflow(cx));
    assert!(view.read_with(cx, |view, _| view.workflow_run.is_none()));
}

/// 工作流停止：取消当前回合、不再推进；引擎报错则标记失败。
#[gpui_kit::test]
fn workflow_stop_cancels_and_engine_error_marks_failed(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });

    let workflow = WorkflowDefinition {
        id: "stop-flow".to_string(),
        name: "停止测试".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "第二步".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &workflow,
        &session_id,
        cx
    )));
    view.update(cx, |view, cx| view.stop_workflow(cx));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::Cancelled
        );
    });
    // 引擎随后的 TurnFinished(cancelled) + Status Idle 不得推进到第二步。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "cancelled".to_string(),
                    duration_ms: 5,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::Cancelled
        );
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(
            !chat
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 b")),
            "停止后不得再发下一步"
        );
    });

    // 重新开始一条，引擎报错 → 失败并停在当前步。
    view.update(cx, |view, cx| view.dismiss_workflow(cx));
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &workflow,
        &session_id,
        cx
    )));
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::Error {
                    session_id: sid.clone(),
                    message: "boom".to_string(),
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Error,
                    error: Some("boom".to_string()),
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::Failed("boom".to_string())
        );
        assert_eq!(
            run.step_state(0),
            crate::shell::workbench::workflow::WorkflowStepState::Failed
        );
    });
}

fn last_sent_prompt(view: &WorkbenchView, session_id: &str) -> Option<(String, String)> {
    view.sent_commands
        .iter()
        .rev()
        .find_map(|command| match command {
            EngineCmd::SendPrompt { session, text } if session.session_id == session_id => {
                Some((session.agent_id.clone(), text.clone()))
            }
            _ => None,
        })
}

fn user_text_present(view: &WorkbenchView, session_id: &str, text: &str) -> bool {
    view.chats.get(session_id).is_some_and(|chat| {
        chat.blocks.iter().any(|block| {
            matches!(
                block,
                Block::User { text: block_text, .. } if block_text == text
            )
        })
    })
}

/// 步骤预设与当前会话不同：推进到该步时在同一工作区新开会话，并把上一步
/// 构造带自定义 Agent 预设的测试配置，避免异步 `Engine::list_agents` 竞态
/// 导致假预设名在 CI 慢时序下被 `preset_launch_error` 拒绝，或抢占默认预设。
fn app_config_with_custom_agents(ids: &[&str]) -> AppConfig {
    let mut config = AppConfig::default();
    config.agents.default_agent = Some("claude-code".to_string());
    config
        .agents
        .custom
        .push(melody_core::config::CustomAgentConfig {
            id: "claude-code".to_string(),
            name: "Claude Code".to_string(),
            description: "workflow test default agent".to_string(),
            command: "echo".to_string(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
        });
    for id in ids {
        config
            .agents
            .custom
            .push(melody_core::config::CustomAgentConfig {
                id: (*id).to_string(),
                name: (*id).to_string(),
                description: "workflow test agent".to_string(),
                command: "melody-nonexistent-test-bin".to_string(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
            });
    }
    config
}

/// 最终回复摘要作为交接上下文带过去；同预设 / 未设预设的后续步骤沿用新会话。
#[gpui_kit::test]
fn workflow_switches_session_on_step_preset_with_handoff_and_keeps_gate(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| {
        cx.new(|_| {
            AppState::new(
                config,
                app_config_with_custom_agents(&["workflow-switch-agent"]),
            )
        })
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });

    let workflow = WorkflowDefinition {
        id: "switch-flow".to_string(),
        name: "切换流程".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "plan".to_string(),
                name: "拆解".to_string(),
                prompt: "执行 plan".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "build".to_string(),
                name: "实现".to_string(),
                prompt: "执行 build".to_string(),
                agent_preset: Some("workflow-switch-agent".to_string()),
                approval_gate: true,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "review".to_string(),
                name: "审查".to_string(),
                prompt: "执行 review".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &workflow,
        &session_id,
        cx
    )));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.session_id(), session_id, "第一步沿用起始会话");
        assert_eq!(run.session_preset(), Some("claude-code"));
        assert_eq!(
            last_sent_prompt(view, &session_id),
            Some(("claude-code".to_string(), "执行 plan".to_string())),
            "未设预设的第一步应下发当前会话的有效预设"
        );
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(chat
            .blocks
            .iter()
            .any(|block| matches!(block, Block::User { text, .. } if text == "执行 plan")));
        // 第一步的最终回复将作为交接摘要。
        let chat = view.chats.get_mut(&session_id).expect("会话");
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "第一步结论：拆成 3 项".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
    });

    // 闸门步骤结束：暂停，不切换会话、不发下一步。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
        );
        assert_eq!(run.session_id(), session_id);
        assert_eq!(run.session_preset(), Some("claude-code"));
    });

    // 确认闸门 → 第二步换了预设：新建会话并切过去，带交接摘要。
    view.update(cx, |view, cx| view.continue_workflow(cx));
    let (new_session_id, sessions) = view.update(cx, |view, _| {
        let new_id = view.active_session.clone().expect("活动会话");
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .clone();
        (new_id, sessions)
    });
    assert_ne!(new_session_id, session_id, "切换后活动会话应变为新会话");
    assert_eq!(sessions.len(), 2, "同一工作区下应新增一个会话");
    let switched = sessions
        .iter()
        .find(|session| session.id == new_session_id)
        .expect("新会话已落库");
    assert_eq!(switched.workspace_id, workspace.id);
    assert_eq!(switched.agent_id, "workflow-switch-agent");
    assert!(
        switched.title.contains("切换流程") && switched.title.contains("实现"),
        "新会话标题应标明工作流与步骤：{}",
        switched.title
    );
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.session_id(), new_session_id);
        assert_eq!(run.session_preset(), Some("workflow-switch-agent"));
        assert_eq!(
            run.step_state(0),
            crate::shell::workbench::workflow::WorkflowStepState::Done
        );
        assert_eq!(
            run.step_state(1),
            crate::shell::workbench::workflow::WorkflowStepState::Running
        );
        let sent = last_sent_prompt(view, &new_session_id).expect("新会话应收到 SendPrompt");
        assert_eq!(sent.0, "workflow-switch-agent");
        assert!(sent.1.contains("执行 build"), "{}", sent.1);
        let chat = view.chats.get(&new_session_id).expect("新会话对话流");
        let user_text = chat
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .expect("新会话应收到交接后的步骤提示词");
        assert!(user_text.contains("【工作流交接】"), "{user_text}");
        assert!(user_text.contains("第一步结论：拆成 3 项"), "{user_text}");
        assert!(user_text.contains("不是完整上下文"), "{user_text}");
        assert!(user_text.contains("执行 build"), "{user_text}");
        assert_eq!(chat.status, SessionStatus::Running);
        let old_chat = view.chats.get(&session_id).expect("旧会话对话流");
        assert!(
            old_chat.blocks.iter().any(|block| matches!(
                block,
                Block::Notice { text } if text.contains("已切换到新会话")
            )),
            "旧会话应如实提示工作流已切到新会话"
        );
    });

    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-workflow-progress").is_some(),
        "新会话上应继续显示工作流进度卡"
    );
    assert!(
        cx.debug_bounds("wb-workflow-switch-1").is_some(),
        "进度蓝图应标出新会话步骤"
    );
    assert!(
        cx.debug_bounds("wb-workflow-switch-0").is_none(),
        "沿用会话的步骤不应标新会话"
    );

    // 换会话后的第二步自带闸门：回合结束应停在新会话的等待确认态。
    let sid = new_session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
        );
        assert_eq!(run.session_id(), new_session_id);
        assert_eq!(
            run.step_state(1),
            crate::shell::workbench::workflow::WorkflowStepState::AwaitingApproval
        );
        let chat = view.chats.get(&new_session_id).expect("新会话");
        assert!(
            !chat
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 review")),
            "新会话里的闸门确认前不得发下一步"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-workflow-continue").is_some(),
        "换会话后的闸门仍应提供继续按钮"
    );
    view.update(cx, |view, cx| view.continue_workflow(cx));

    // 第三步未指定预设：沿用第二步的新会话，不再新建会话，提示词不加交接头。
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.session_id(), new_session_id);
        assert_eq!(run.current_index(), 2);
        assert!(run.is_running());
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .len();
        assert_eq!(sessions, 2, "未指定预设的步骤复用当前会话");
        let chat = view.chats.get(&new_session_id).expect("新会话");
        let last_user = chat.blocks.iter().rev().find_map(|block| match block {
            Block::User { text, .. } => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(last_user, Some("执行 review"));
        assert_eq!(chat.status, SessionStatus::Running);
        assert_eq!(
            last_sent_prompt(view, &new_session_id),
            Some((
                "workflow-switch-agent".to_string(),
                "执行 review".to_string()
            )),
            "未设预设的后续步骤必须用当前会话预设，而不是 Composer 的 Agent"
        );
    });

    let sid = new_session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(
            run.phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::Completed
        );
    });
}

/// 第一步就指定了与起始会话不同的预设：启动时直接在新会话里跑，空草稿不落库。
#[gpui_kit::test]
fn workflow_first_step_preset_switches_from_draft_without_leaving_empty_session(
    cx: &mut TestAppContext,
) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(config, app_config_with_custom_agents(&["first-step-agent"])))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "first-switch".to_string(),
        name: "首步切换".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: Some("first-step-agent".to_string()),
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "第二步".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));
    view.update(cx, |view, _| {
        let active = view.active_session.clone().expect("活动会话");
        assert_ne!(active, draft_id);
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.session_id(), active);
        assert_eq!(run.session_preset(), Some("first-step-agent"));
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .clone();
        assert_eq!(sessions.len(), 1, "被替换的空草稿不应落库");
        assert_eq!(sessions[0].id, active);
        assert_eq!(sessions[0].agent_id, "first-step-agent");
        let chat = view.chats.get(&active).expect("新会话");
        let user_text = chat
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .expect("新会话应收到第一步提示词");
        assert_eq!(user_text, "执行 a", "第一步没有上一步可交接");
    });

    let active = view.read_with(cx, |view, _| view.active_session.clone().expect("活动会话"));
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: active.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: active.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.session_id(), active, "未指定预设的第二步沿用新会话");
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .len();
        assert_eq!(sessions, 1);
    });
}

/// 交接摘要只取刚结束的步骤：上一步只有工具调用时，不得把更早步骤的助手回复当摘要。
#[gpui_kit::test]
fn workflow_handoff_ignores_earlier_assistant_text_when_previous_step_is_tool_only(
    cx: &mut TestAppContext,
) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::{ToolCallView, TurnUsage};

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| {
        cx.new(|_| {
            AppState::new(
                config,
                app_config_with_custom_agents(&["workflow-switch-agent"]),
            )
        })
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "tool-only-handoff".to_string(),
        name: "工具步骤交接".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "工具步骤".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "c".to_string(),
                name: "切换步骤".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: Some("workflow-switch-agent".to_string()),
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &workflow,
        &session_id,
        cx
    )));
    view.update(cx, |view, _| {
        let chat = view.chats.get_mut(&session_id).expect("会话");
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "更早步骤的结论".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
    });
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    // 第二步只有工具调用，没有助手正文。
    view.update(cx, |view, _| {
        let chat = view.chats.get_mut(&session_id).expect("会话");
        chat.blocks.push(Block::Tool {
            view: ToolCallView {
                id: "tool-1".to_string(),
                tool_name: Some("bash".to_string()),
                plugin_name: None,
                title: "运行测试".to_string(),
                kind: "execute".to_string(),
                status: "completed".to_string(),
                content: "ok".to_string(),
                input: None,
                output: None,
                diffs: Vec::new(),
                locations: Vec::new(),
                duration_ms: Some(1),
            },
            expanded: false,
        });
    });
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let new_id = view.active_session.clone().expect("活动会话");
        assert_ne!(new_id, session_id, "第三步应切换到新会话");
        let chat = view.chats.get(&new_id).expect("新会话对话流");
        let user_text = chat
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::User { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .expect("新会话应收到第三步提示词");
        assert!(
            user_text.contains("没有可用的文字回复摘要"),
            "工具步骤没有助手正文时必须如实说明没有摘要：{user_text}"
        );
        assert!(
            !user_text.contains("更早步骤的结论"),
            "不得把更早步骤的助手回复冒充为上一步摘要：{user_text}"
        );
        assert!(user_text.contains("执行 c"), "{user_text}");
    });
}

/// 步骤预设缺失 / 启动失败：标记运行失败并给出清晰中文错误，不切走会话。
#[gpui_kit::test]
fn workflow_switch_failures_mark_run_failed_with_clear_error(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.agents = vec![
            AgentSummary {
                id: "claude-code".to_string(),
                name: "Claude Code".to_string(),
                description: String::new(),
                installed: true,
                version: None,
                managed_version: None,
                acp: AgentAcpState::Ready,
                acp_note: None,
                install_hint: None,
                distribution: None,
            },
            AgentSummary {
                id: "codex".to_string(),
                name: "Codex".to_string(),
                description: String::new(),
                installed: true,
                version: None,
                managed_version: None,
                acp: AgentAcpState::Ready,
                acp_note: None,
                install_hint: None,
                distribution: None,
            },
        ];
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("claude-code".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });

    let missing_preset = WorkflowDefinition {
        id: "missing-preset".to_string(),
        name: "缺失预设".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "第二步".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: Some("ghost-agent".to_string()),
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &missing_preset,
        &session_id,
        cx
    )));
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        match run.phase() {
            crate::shell::workbench::workflow::WorkflowRunPhase::Failed(message) => {
                assert!(message.contains("ghost-agent"), "{message}");
                assert!(message.contains("找不到"), "{message}");
            }
            other => panic!("缺失预设应把工作流标记为失败，实际：{other:?}"),
        }
        assert_eq!(run.session_id(), session_id, "失败时不切换会话");
        assert_eq!(
            run.session_preset(),
            Some("claude-code"),
            "切换失败后进度卡当前 Agent 仍应是原会话预设，而不是未启动的 ghost-agent"
        );
        assert_eq!(
            run.step_state(1),
            crate::shell::workbench::workflow::WorkflowStepState::Failed
        );
        assert_eq!(
            view.active_session.as_deref(),
            Some(session_id.as_str()),
            "缺失预设不应把用户切去别的会话"
        );
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .len();
        assert_eq!(sessions, 1, "失败时不应留下半成品新会话");
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(
            !chat
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "执行 b")),
            "缺失预设的步骤提示词不得发出"
        );
    });

    // 草稿上第一步就切换失败：保留原草稿会话，不把用户留在不存在的会话里。
    let draft_id = view.update(cx, |view, cx| {
        view.dismiss_workflow(cx);
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("新草稿会话")
    });
    let first_step_missing = WorkflowDefinition {
        id: "first-step-missing".to_string(),
        name: "首步缺失".to_string(),
        description: String::new(),
        steps: vec![WorkflowStepConfig {
            id: "a".to_string(),
            name: "第一步".to_string(),
            prompt: "执行 a".to_string(),
            agent_preset: Some("ghost-agent".to_string()),
            approval_gate: false,
            parallel_group: None,
        }],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &first_step_missing,
        &draft_id,
        cx
    )));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        match run.phase() {
            crate::shell::workbench::workflow::WorkflowRunPhase::Failed(message) => {
                assert!(message.contains("ghost-agent"), "{message}");
            }
            other => panic!("首步缺失预设应标记失败，实际：{other:?}"),
        }
        assert_eq!(view.active_session.as_deref(), Some(draft_id.as_str()));
        assert_eq!(
            run.session_preset(),
            Some("claude-code"),
            "首步切换失败时当前预设保持原值"
        );
        assert!(
            view.draft_session
                .as_ref()
                .is_some_and(|draft| draft.id == draft_id),
            "切换失败时草稿会话必须保留"
        );
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .len();
        assert_eq!(sessions, 1, "失败时不应落库新会话");
    });

    // 启动新会话失败（引擎不可用）：同样标记失败且不切走会话。
    view.update(cx, |view, cx| {
        view.dismiss_workflow(cx);
        view.select_session(&workspace.id, &session_id, cx);
    });
    let gated = WorkflowDefinition {
        id: "store-failure".to_string(),
        name: "启动失败".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "第二步".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: Some("codex".to_string()),
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &gated,
        &session_id,
        cx
    )));
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    // 确认前引擎掉线：切换新会话失败，工作流标记失败并保留原会话。
    let engine_handle = view.update(cx, |view, _| view.engine.borrow_mut().take());
    assert!(engine_handle.is_some(), "测试用引擎句柄存在");
    view.update(cx, |view, cx| view.continue_workflow(cx));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        match run.phase() {
            crate::shell::workbench::workflow::WorkflowRunPhase::Failed(message) => {
                assert!(message.contains("引擎不可用"), "{message}");
            }
            other => panic!("启动新会话失败应标记失败，实际：{other:?}"),
        }
        assert_eq!(view.active_session.as_deref(), Some(session_id.as_str()));
        assert_eq!(
            run.session_preset(),
            Some("claude-code"),
            "启动新会话失败后当前预设保持原会话预设"
        );
    });
    drop(engine_handle);
}

/// 非闸门切换：旧会话的排队消息整队转到新会话，旧会话不会在 Status Idle 时并发发出。
#[gpui_kit::test]
fn workflow_non_gated_switch_transfers_old_session_queue_to_new_session(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| {
        cx.new(|_| {
            AppState::new(
                config,
                app_config_with_custom_agents(&["queue-switch-agent"]),
            )
        })
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "queue-switch".to_string(),
        name: "队列切换".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "切换步骤".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: Some("queue-switch-agent".to_string()),
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "c".to_string(),
                name: "最后一步".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &workflow,
        &session_id,
        cx
    )));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("排队消息".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.queued
                .get(&session_id)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["排队消息"]),
            "运行中的用户消息先入旧会话队列"
        );
    });

    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    let new_session_id =
        view.read_with(cx, |view, _| view.active_session.clone().expect("活动会话"));
    assert_ne!(new_session_id, session_id, "非闸门切换应进入新会话");
    view.update(cx, |view, _| {
        assert!(
            view.queued
                .get(&session_id)
                .is_none_or(|queue| queue.is_empty()),
            "旧会话队列应已清空"
        );
        let moved = view.queued.get(&new_session_id).expect("新会话应接手队列");
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].text, "排队消息");
        assert!(
            !user_text_present(view, &session_id, "排队消息"),
            "旧会话不得并发收到排队消息"
        );
        assert!(
            !user_text_present(view, &new_session_id, "排队消息"),
            "新会话正在跑工作流步骤，排队消息不得插进步骤之间"
        );
        assert!(
            !view.sent_commands.iter().any(|command| matches!(
                command,
                EngineCmd::SendPrompt { text, .. } if text == "排队消息"
            )),
            "切换瞬间不得把队列消息发出去"
        );
    });
    let stored_old = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&session_id)
            .expect("读旧队列")
    });
    assert!(stored_old.prompts.is_empty(), "旧会话落库队列应清空");
    let stored_new = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&new_session_id)
            .expect("读新队列")
    });
    assert_eq!(stored_new.prompts.len(), 1);
    assert_eq!(stored_new.prompts[0].text, "排队消息");

    // 第二步结束 → 第三步沿用新会话且仍在运行：队列继续等待，不插进步骤之间。
    let sid = new_session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.current_index(), 2);
        assert_eq!(
            view.queued
                .get(&new_session_id)
                .map(|queue| queue.len())
                .unwrap_or(0),
            1,
            "工作流运行期间队列继续留到结束后"
        );
        assert!(
            !view.sent_commands.iter().any(|command| matches!(
                command,
                EngineCmd::SendPrompt { text, .. } if text == "排队消息"
            )),
            "步骤之间不得插队派发"
        );
    });

    // 最后一步结束 → 工作流完成，队列消息在新会话里正常派发。
    let sid = new_session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        assert_eq!(
            last_sent_prompt(view, &new_session_id).map(|(_, text)| text),
            Some("排队消息".to_string()),
            "工作流完成后排队消息应在接手它的新会话发出"
        );
        assert!(user_text_present(view, &new_session_id, "排队消息"));
        assert!(!user_text_present(view, &session_id, "排队消息"));
    });
}

/// 闸门切换：等待确认期间排队的消息随切换转到新会话，不留在旧会话无人接手。
#[gpui_kit::test]
fn workflow_gated_switch_transfers_queued_prompts_in_order(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(config, app_config_with_custom_agents(&["queue-gate-agent"])))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "gated-queue-switch".to_string(),
        name: "闸门队列切换".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "切换步骤".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: Some("queue-gate-agent".to_string()),
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &workflow,
        &session_id,
        cx
    )));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("闸门排队一".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.workflow_run.as_ref().expect("运行中").phase(),
            &crate::shell::workbench::workflow::WorkflowRunPhase::AwaitingApproval
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("闸门排队二".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.queued
                .get(&session_id)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["闸门排队一", "闸门排队二"]),
            "闸门等待期间的排队消息留在旧会话"
        );
    });

    view.update(cx, |view, cx| view.continue_workflow(cx));
    let new_session_id =
        view.read_with(cx, |view, _| view.active_session.clone().expect("活动会话"));
    assert_ne!(new_session_id, session_id);
    view.update(cx, |view, _| {
        assert!(
            view.queued
                .get(&session_id)
                .is_none_or(|queue| queue.is_empty()),
            "旧会话队列应随切换清空"
        );
        let moved = view.queued.get(&new_session_id).expect("新会话接手队列");
        assert_eq!(
            moved.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(),
            vec!["闸门排队一", "闸门排队二"],
            "排队顺序必须保留"
        );
        assert!(
            !view.sent_commands.iter().any(|command| matches!(
                command,
                EngineCmd::SendPrompt { text, .. }
                    if text == "闸门排队一" || text == "闸门排队二"
            )),
            "闸门切换后不得立即派发排队消息"
        );
        assert!(!user_text_present(view, &session_id, "闸门排队一"));
        assert!(!user_text_present(view, &new_session_id, "闸门排队一"));
    });
    let stored_old = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&session_id)
            .expect("读旧队列")
    });
    assert!(stored_old.prompts.is_empty());
    let stored_new = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .list_queued_prompts(&new_session_id)
            .expect("读新队列")
    });
    assert_eq!(
        stored_new
            .prompts
            .iter()
            .map(|prompt| prompt.text.as_str())
            .collect::<Vec<_>>(),
        vec!["闸门排队一", "闸门排队二"]
    );
}

fn sent_prompt(view: &WorkbenchView, needle: &str) -> Option<(String, String, String)> {
    view.sent_commands
        .iter()
        .rev()
        .find_map(|command| match command {
            EngineCmd::SendPrompt { session, text } if text.contains(needle) => Some((
                session.session_id.clone(),
                session.agent_id.clone(),
                text.clone(),
            )),
            _ => None,
        })
}

/// 并行组：前一步结束后，组内两步各自新开独立会话并发派发，都带上一步交接摘要；
/// 两步都完成才结束整条工作流。
#[gpui_kit::test]
fn workflow_parallel_group_runs_separate_sessions_concurrently_with_handoff(
    cx: &mut TestAppContext,
) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });

    let workflow = WorkflowDefinition {
        id: "parallel-flow".to_string(),
        name: "并行流程".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "plan".to_string(),
                name: "拆解".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
            WorkflowStepConfig {
                id: "front".to_string(),
                name: "并行一".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "back".to_string(),
                name: "并行二".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view.start_workflow_run(
        &workflow,
        &session_id,
        cx
    )));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.session_id(), session_id, "第一步沿用起始会话");
        assert_eq!(run.step_state(0), WorkflowStepState::Running);
        assert_eq!(run.step_state(1), WorkflowStepState::Pending);
        let chat = view.chats.get_mut(&session_id).expect("会话");
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "拆解结论：两项并行".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
    });

    // 第一步结束 → 并行组两步同时派发。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });

    let (a_session, b_session) = view.update(cx, |view, _| {
        let prompt_a = sent_prompt(view, "执行 b").expect("并行一应收到展开后的提示词");
        let prompt_b = sent_prompt(view, "执行 c").expect("并行二应收到展开后的提示词");
        assert_ne!(prompt_a.0, session_id, "并行步骤必须使用新会话");
        assert_ne!(prompt_b.0, session_id, "并行步骤必须使用新会话");
        assert_ne!(prompt_a.0, prompt_b.0, "同预设的并行步骤也必须各自独立会话");
        assert_eq!(prompt_a.1, "claude-code");
        assert_eq!(prompt_b.1, "claude-code");
        for (text, step_prompt) in [(&prompt_a.2, "执行 b"), (&prompt_b.2, "执行 c")] {
            assert!(text.contains("【工作流交接】"), "{text}");
            assert!(text.contains("拆解结论：两项并行"), "{text}");
            assert!(text.contains("不是完整上下文"), "{text}");
            assert!(text.contains(step_prompt), "{text}");
        }
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .clone();
        assert_eq!(sessions.len(), 3, "起始会话 + 两个并行新会话");
        for new_id in [&prompt_a.0, &prompt_b.0] {
            let session = sessions
                .iter()
                .find(|session| &session.id == new_id)
                .expect("新会话已落库");
            assert_eq!(session.workspace_id, workspace.id);
            assert_eq!(session.agent_id, "claude-code");
        }
        assert_eq!(
            view.active_session.as_deref(),
            Some(prompt_b.0.as_str()),
            "组内最后一步的会话成为活动会话"
        );
        let run = view.workflow_run.as_ref().expect("运行中");
        assert!(run.is_running());
        assert_eq!(run.step_state(0), WorkflowStepState::Done);
        assert_eq!(run.step_state(1), WorkflowStepState::Running);
        assert_eq!(run.step_state(2), WorkflowStepState::Running);
        assert_eq!(run.session_id(), prompt_b.0);
        assert_eq!(run.session_preset(), Some("claude-code"));
        assert!(run.progress_label().contains("并行组「g」"));
        assert_eq!(
            view.statuses.get(&prompt_a.0).copied(),
            Some(SessionStatus::Running)
        );
        assert_eq!(
            view.statuses.get(&prompt_b.0).copied(),
            Some(SessionStatus::Running)
        );
        (prompt_a.0, prompt_b.0)
    });

    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-workflow-progress").is_some(),
        "并行会话上应显示工作流进度卡"
    );
    assert!(
        cx.debug_bounds("wb-workflow-parallel-1").is_some(),
        "蓝图应渲染并行组容器"
    );
    assert!(
        cx.debug_bounds("wb-workflow-switch-1").is_some()
            && cx.debug_bounds("wb-workflow-switch-2").is_some(),
        "并行步骤应各自标出独立会话"
    );

    // 只有一步结束：继续等另一步，不提前完成。
    let first = a_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: first.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: first.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert!(run.is_running());
        assert_eq!(run.step_state(0), WorkflowStepState::Done);
        assert_eq!(run.step_state(1), WorkflowStepState::Done);
        assert_eq!(run.step_state(2), WorkflowStepState::Running);
        assert_eq!(
            view.statuses.get(&a_session).copied(),
            Some(SessionStatus::Idle),
            "已完成的并行会话应回到 Idle，不能被误标为运行中"
        );
    });

    // 最后一步结束 → 整组完成，工作流完成。
    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
        assert_eq!(run.step_state(0), WorkflowStepState::Done);
        assert_eq!(run.step_state(1), WorkflowStepState::Done);
        assert_eq!(run.step_state(2), WorkflowStepState::Done);
    });
}

/// 并行组带人工确认闸门：整组全部完成后才等待确认，确认后从组内最后一步会话继续。
#[gpui_kit::test]
fn workflow_parallel_group_gate_waits_for_all_then_continues_on_last_session(
    cx: &mut TestAppContext,
) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });

    let workflow = WorkflowDefinition {
        id: "parallel-gate".to_string(),
        name: "并行闸门".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "并行一".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "并行二".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "c".to_string(),
                name: "后续".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));

    let (a_session, b_session) = view.update(cx, |view, _| {
        let prompt_a = sent_prompt(view, "执行 a").expect("并行一应已派发");
        let prompt_b = sent_prompt(view, "执行 b").expect("并行二应已派发");
        assert_ne!(prompt_a.0, prompt_b.0, "并行步骤各自独立会话");
        assert!(
            !prompt_a.2.contains("【工作流交接】") && !prompt_b.2.contains("【工作流交接】"),
            "第一组没有上一步可交接"
        );
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .clone();
        assert_eq!(
            sessions.len(),
            2,
            "空草稿被两个并行新会话替换，不应落库空会话"
        );
        assert!(!view.chats.contains_key(&draft_id), "空草稿对话流应被清理");
        assert_eq!(
            view.active_session.as_deref(),
            Some(prompt_b.0.as_str()),
            "组内最后一步的会话成为活动会话"
        );
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.step_state(0), WorkflowStepState::Running);
        assert_eq!(run.step_state(1), WorkflowStepState::Running);
        assert_eq!(run.step_state(2), WorkflowStepState::Pending);
        (prompt_a.0, prompt_b.0)
    });

    // 第一步完成：还没到闸门。
    let first = a_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: first.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: first.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert!(run.is_running(), "组内还有步骤在跑，不能提前进闸门");
        assert_eq!(run.step_state(0), WorkflowStepState::Done);
        assert_eq!(run.step_state(1), WorkflowStepState::Running);
        assert!(sent_prompt(view, "执行 c").is_none());
    });

    // 第二步完成：整个并行组结束，闸门等待确认。
    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert_eq!(run.phase(), &WorkflowRunPhase::AwaitingApproval);
        assert_eq!(run.step_state(0), WorkflowStepState::Done);
        assert_eq!(run.step_state(1), WorkflowStepState::AwaitingApproval);
        assert_eq!(run.step_state(2), WorkflowStepState::Pending);
        assert_eq!(run.session_id(), b_session);
        assert!(run.progress_label().contains("等待确认"));
        assert!(
            sent_prompt(view, "执行 c").is_none(),
            "闸门未确认不得派发后续步骤"
        );
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-workflow-continue").is_some());

    // 闸门等待期间在主会话发送后续消息：进入队列，不插进后续步骤。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("闸门排队".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.queued
                .get(&b_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["闸门排队"]),
            "闸门等待期间主会话的后续消息应进入队列"
        );
        assert!(sent_prompt(view, "闸门排队").is_none());
    });

    // 确认闸门 → 后续顺序步骤沿用组内最后一步会话，不新开会话。
    view.update(cx, |view, cx| view.continue_workflow(cx));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert!(run.is_running());
        assert_eq!(run.step_state(0), WorkflowStepState::Done);
        assert_eq!(run.step_state(1), WorkflowStepState::Done);
        assert_eq!(run.step_state(2), WorkflowStepState::Running);
        assert_eq!(run.session_id(), b_session);
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .len();
        assert_eq!(sessions, 2, "后续顺序步骤复用组内最后一步会话");
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "执行 c".to_string()))
        );
        assert_eq!(
            last_sent_prompt(view, &a_session),
            Some(("claude-code".to_string(), "执行 a".to_string())),
            "后续步骤不应发到非主并行会话"
        );
        assert!(
            sent_prompt(view, "闸门排队").is_none(),
            "后续步骤运行中不得派发排队消息"
        );
    });

    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
        assert_eq!(run.step_state(2), WorkflowStepState::Done);
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "闸门排队".to_string())),
            "工作流结束后主会话里的排队消息应被派发"
        );
        assert!(user_text_present(view, &b_session, "闸门排队"));
    });
}

/// 并行组派发中某一步会话启动失败：记录失败步骤、取消已发送步骤、不再派发剩余组内步骤。
#[gpui_kit::test]
fn workflow_parallel_failure_stops_remaining_steps_without_dispatch(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.agents = vec![AgentSummary {
            id: "claude-code".to_string(),
            name: "Claude Code".to_string(),
            description: String::new(),
            installed: true,
            version: None,
            managed_version: None,
            acp: AgentAcpState::Ready,
            acp_note: None,
            install_hint: None,
            distribution: None,
        }];
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("claude-code".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });

    let workflow = WorkflowDefinition {
        id: "parallel-fail".to_string(),
        name: "并行失败".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "第二步".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: Some("ghost-agent".to_string()),
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "c".to_string(),
                name: "第三步".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));

    let a_session = view.update(cx, |view, _| {
        let prompt_a = sent_prompt(view, "执行 a").expect("第一步应已派发");
        assert!(
            sent_prompt(view, "执行 b").is_none(),
            "预设缺失的第二步不得派发"
        );
        assert!(
            sent_prompt(view, "执行 c").is_none(),
            "失败后不得继续派发剩余组内步骤"
        );
        assert!(
            view.sent_commands.iter().any(|command| matches!(
                command,
                EngineCmd::CancelTurn { session_id } if session_id == &prompt_a.0
            )),
            "已发送的并行步骤回合应被取消"
        );
        let sessions = view.store.as_ref().expect("store").list().expect("列表")[0]
            .sessions
            .clone();
        assert_eq!(sessions.len(), 1, "失败步骤与剩余步骤都不应创建会话");
        assert!(
            view.chats
                .values()
                .all(|chat| !chat.blocks.iter().any(|block| matches!(
                    block,
                    Block::User { text, .. } if text.contains("执行 b") || text.contains("执行 c")
                ))),
            "未派发的步骤不得出现在任何对话流里"
        );
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(run.failed_step(), Some(1));
        assert_eq!(run.step_state(0), WorkflowStepState::Cancelled);
        assert_eq!(run.step_state(1), WorkflowStepState::Failed);
        assert_eq!(run.step_state(2), WorkflowStepState::Pending);
        match run.phase() {
            WorkflowRunPhase::Failed(message) => {
                assert!(message.contains("步骤「第二步」失败"), "{message}");
                assert!(message.contains("ghost-agent"), "{message}");
                assert!(message.contains("找不到"), "{message}");
            }
            other => panic!("应标记失败，实际：{other:?}"),
        }
        assert_eq!(
            view.active_session.as_deref(),
            Some(prompt_a.0.as_str()),
            "已派发的并行会话应保留为活动会话"
        );
        prompt_a.0
    });

    // 已取消步骤随后的 TurnFinished 不得再推进或改写失败状态。
    let sid = a_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sid.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "cancelled".to_string(),
                    duration_ms: 5,
                },
                EngineEvent::Status {
                    session_id: sid.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        match run.phase() {
            WorkflowRunPhase::Failed(message) => assert!(message.contains("ghost-agent")),
            other => panic!("失败状态应保持，实际：{other:?}"),
        }
        assert_eq!(run.step_state(2), WorkflowStepState::Pending);
    });
}

/// 并行组运行时某一步引擎报错：标记具体失败步骤、取消兄弟步骤、后续步骤不再派发。
#[gpui_kit::test]
fn workflow_parallel_runtime_error_cancels_siblings_and_fails_run(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "parallel-error".to_string(),
        name: "并行报错".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "第一步".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "第二步".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "c".to_string(),
                name: "后续".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));
    let (a_session, b_session) = view.update(cx, |view, _| {
        let a = sent_prompt(view, "执行 a").expect("第一步已派发");
        let b = sent_prompt(view, "执行 b").expect("第二步已派发");
        assert_ne!(a.0, b.0);
        (a.0, b.0)
    });

    let first = a_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::Error {
                    session_id: first.clone(),
                    message: "boom".to_string(),
                },
                EngineEvent::Status {
                    session_id: first.clone(),
                    status: SessionStatus::Error,
                    error: Some("boom".to_string()),
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(run.failed_step(), Some(0));
        assert_eq!(run.step_state(0), WorkflowStepState::Failed);
        assert_eq!(run.step_state(1), WorkflowStepState::Cancelled);
        assert_eq!(run.step_state(2), WorkflowStepState::Pending);
        match run.phase() {
            WorkflowRunPhase::Failed(message) => {
                assert!(message.contains("步骤「第一步」失败"), "{message}");
                assert!(message.contains("boom"), "{message}");
            }
            other => panic!("应失败，实际：{other:?}"),
        }
        assert!(
            view.sent_commands.iter().any(|command| matches!(
                command,
                EngineCmd::CancelTurn { session_id } if session_id == &b_session
            )),
            "仍在运行的兄弟并行步骤应收到 CancelTurn"
        );
        assert!(
            sent_prompt(view, "执行 c").is_none(),
            "失败后不得派发后续步骤"
        );
    });

    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::TurnFinished {
                session_id: second.clone(),
                usage: TurnUsage::default(),
                stop_reason: "cancelled".to_string(),
                duration_ms: 5,
            }],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert!(matches!(run.phase(), WorkflowRunPhase::Failed(_)));
        assert_eq!(run.step_state(2), WorkflowStepState::Pending);
    });
}

/// 并行组乱序完成：主会话先结束、兄弟后结束并让工作流完成时，主会话里排队的
/// 后续消息必须在工作流结束后被派发，且不能被随后的 Status Idle 覆盖回 Idle。
#[gpui_kit::test]
fn workflow_parallel_out_of_order_completion_dispatches_queued_prompt_on_primary(
    cx: &mut TestAppContext,
) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "parallel-out-of-order".to_string(),
        name: "并行乱序".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "并行一".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "并行二".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));
    let (a_session, b_session) = view.update(cx, |view, _| {
        let a = sent_prompt(view, "执行 a").expect("并行一已派发");
        let b = sent_prompt(view, "执行 b").expect("并行二已派发");
        assert_ne!(a.0, b.0);
        assert_eq!(
            view.active_session.as_deref(),
            Some(b.0.as_str()),
            "组内最后一步会话是主会话"
        );
        (a.0, b.0)
    });

    // 向主会话排队一条后续消息（此刻主会话仍在运行）。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("后续消息".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.queued
                .get(&b_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["后续消息"])
        );
        assert!(sent_prompt(view, "后续消息").is_none());
    });

    // 主会话先完成（乱序：兄弟步骤仍在跑）。
    let primary = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: primary.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: primary.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert!(run.is_running(), "兄弟步骤仍在运行");
        assert_eq!(run.step_state(0), WorkflowStepState::Running);
        assert_eq!(run.step_state(1), WorkflowStepState::Done);
        assert!(
            sent_prompt(view, "后续消息").is_none(),
            "工作流仍活动时不得派发主会话队列"
        );
        assert!(view.queued.get(&b_session).is_some_and(|q| q.len() == 1));
    });

    // 兄弟步骤最后完成 → 工作流 Completed，主会话队列必须被派发。
    let sibling = a_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: sibling.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: sibling.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
        assert_eq!(run.step_state(0), WorkflowStepState::Done);
        assert_eq!(run.step_state(1), WorkflowStepState::Done);
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "后续消息".to_string())),
            "乱序完成后主会话里的排队消息应被派发"
        );
        assert!(user_text_present(view, &b_session, "后续消息"));
        assert!(view.queued.get(&b_session).is_none_or(|q| q.is_empty()));
        assert_eq!(
            view.chats.get(&b_session).expect("主会话").status,
            SessionStatus::Running,
            "刚派发的排队消息不能被同批 Status Idle 覆盖回 Idle"
        );
    });
}

/// 非主并行会话运行中「立即发送」不得插话，必须排队；而不再运行的并行会话在
/// 工作流仍活动时发送普通消息也仍按工作流归属排队，待整组结束后按顺序派发。
#[gpui_kit::test]
fn workflow_parallel_non_primary_session_blocks_steer_and_queues(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "parallel-non-primary".to_string(),
        name: "并行非主".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "并行一".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "并行二".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));
    let (a_session, b_session) = view.update(cx, |view, _| {
        let a = sent_prompt(view, "执行 a").expect("并行一已派发");
        let b = sent_prompt(view, "执行 b").expect("并行二已派发");
        (a.0, b.0)
    });

    // 切到非主并行会话并「立即发送」：必须退回归队，不得下发 SteerPrompt。
    view.update(cx, |view, cx| {
        view.select_session(&workspace.id, &a_session, cx);
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("非主插话".to_string(), window, cx)
            });
            view.send_prompt_now(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(view.active_session.as_deref(), Some(a_session.as_str()));
        assert_eq!(
            view.queued
                .get(&a_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["非主插话"]),
            "非主并行会话运行中「立即发送」应排队"
        );
        assert!(
            !view
                .sent_commands
                .iter()
                .any(|command| matches!(command, EngineCmd::SteerPrompt { .. })),
            "工作流并行步骤进行中不得向非主会话插话"
        );
        assert!(!user_text_present(view, &a_session, "非主插话"));
    });

    // 非主会话先结束：它的队列转交给主会话，工作流继续等活动中的兄弟。
    let first = a_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: first.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: first.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.queued
                .get(&b_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["非主插话"]),
            "已结束的非主并行会话队列应转交主会话"
        );
        assert!(view.queued.get(&a_session).is_none_or(|q| q.is_empty()));
        assert!(sent_prompt(view, "非主插话").is_none());
    });

    // 已结束的非主会话状态为 Idle，但工作流仍活动：普通发送也必须排队而不是直发。
    view.update(cx, |view, cx| {
        view.select_session(&workspace.id, &a_session, cx);
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("完成后消息".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.queued
                .get(&a_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["完成后消息"]),
            "工作流活动期间非主并行会话的普通发送也应排队"
        );
        assert!(sent_prompt(view, "完成后消息").is_none());
        assert!(!user_text_present(view, &a_session, "完成后消息"));
    });

    // 主会话最后完成 → 工作流 Completed，两条排队消息按顺序依次派发。
    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "非主插话".to_string())),
            "工作流结束后应先派发最早排队的消息"
        );
        assert_eq!(
            view.queued
                .get(&b_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["完成后消息"]),
            "第二条排队消息等第一条回合结束再发"
        );
    });

    // 第一条排队消息回合结束：第二条按顺序派发。
    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "完成后消息".to_string()))
        );
        assert!(user_text_present(view, &b_session, "非主插话"));
        assert!(user_text_present(view, &b_session, "完成后消息"));
    });
}

/// 并行组闸门等待期间往非主会话排队的消息：确认闸门推进到后续步骤前必须归并到
/// 主会话，并在工作流结束后从延续会话派发出去。
#[gpui_kit::test]
fn workflow_parallel_gate_continue_transfers_non_primary_queued_prompt_to_continuation(
    cx: &mut TestAppContext,
) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "parallel-gate-queue".to_string(),
        name: "并行闸门队列".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "并行一".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "并行二".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "c".to_string(),
                name: "后续".to_string(),
                prompt: "执行 c".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: None,
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));
    let (a_session, b_session) = view.update(cx, |view, _| {
        let a = sent_prompt(view, "执行 a").expect("并行一已派发");
        let b = sent_prompt(view, "执行 b").expect("并行二已派发");
        (a.0, b.0)
    });

    // 两步都结束 → 整组完成，停在闸门。
    let first = a_session.clone();
    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: first.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: first.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.workflow_run.as_ref().expect("运行中").phase(),
            &WorkflowRunPhase::AwaitingApproval
        );
    });

    // 闸门期间切到非主并行会话排队（状态为 Idle，但因工作流仍活动而排队）。
    view.update(cx, |view, cx| {
        view.select_session(&workspace.id, &a_session, cx);
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("闸门非主排队".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(view.active_session.as_deref(), Some(a_session.as_str()));
        assert_eq!(
            view.queued
                .get(&a_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["闸门非主排队"]),
            "闸门期间非主并行会话的后续消息应排队"
        );
        assert!(sent_prompt(view, "闸门非主排队").is_none());
    });

    // 确认闸门：推进前把非主会话队列归并到主会话，再派发后续步骤。
    view.update(cx, |view, cx| view.continue_workflow(cx));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行中");
        assert!(run.is_running());
        assert_eq!(run.step_state(2), WorkflowStepState::Running);
        assert_eq!(run.session_id(), b_session);
        assert!(
            view.queued.get(&a_session).is_none_or(|q| q.is_empty()),
            "非主并行会话队列应已归并"
        );
        assert_eq!(
            view.queued
                .get(&b_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["闸门非主排队"]),
            "队列应归并到延续会话"
        );
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "执行 c".to_string())),
            "先派发后续步骤，排队消息不得插进步骤之间"
        );
        assert!(sent_prompt(view, "闸门非主排队").is_none());
    });

    // 后续步骤结束 → 工作流 Completed，排队消息在延续会话派发。
    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(run.phase(), &WorkflowRunPhase::Completed);
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "闸门非主排队".to_string())),
            "归并到延续会话的排队消息应在工作流结束后派发"
        );
        assert!(user_text_present(view, &b_session, "闸门非主排队"));
        assert!(view.queued.get(&b_session).is_none_or(|q| q.is_empty()));
    });
}

/// 在并行组闸门等待时停止工作流：空闲会话里已排队的后续消息应立即派发。
#[gpui_kit::test]
fn workflow_stop_at_gate_flushes_queued_prompt(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let draft_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    let workflow = WorkflowDefinition {
        id: "parallel-gate-stop".to_string(),
        name: "并行闸门停止".to_string(),
        description: String::new(),
        steps: vec![
            WorkflowStepConfig {
                id: "a".to_string(),
                name: "并行一".to_string(),
                prompt: "执行 a".to_string(),
                agent_preset: None,
                approval_gate: false,
                parallel_group: Some("g".to_string()),
            },
            WorkflowStepConfig {
                id: "b".to_string(),
                name: "并行二".to_string(),
                prompt: "执行 b".to_string(),
                agent_preset: None,
                approval_gate: true,
                parallel_group: Some("g".to_string()),
            },
        ],
    };
    assert!(view.update(cx, |view, cx| view
        .start_workflow_run(&workflow, &draft_id, cx)));
    let (a_session, b_session) = view.update(cx, |view, _| {
        let a = sent_prompt(view, "执行 a").expect("并行一已派发");
        let b = sent_prompt(view, "执行 b").expect("并行二已派发");
        (a.0, b.0)
    });

    let first = a_session.clone();
    let second = b_session.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![
                EngineEvent::TurnFinished {
                    session_id: first.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: first.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
                EngineEvent::TurnFinished {
                    session_id: second.clone(),
                    usage: TurnUsage::default(),
                    stop_reason: "end_turn".to_string(),
                    duration_ms: 10,
                },
                EngineEvent::Status {
                    session_id: second.clone(),
                    status: SessionStatus::Idle,
                    error: None,
                },
            ],
            cx,
        );
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.workflow_run.as_ref().expect("运行中").phase(),
            &WorkflowRunPhase::AwaitingApproval
        );
    });

    // 闸门等待期间在主会话排队一条消息。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("停止前排队".to_string(), window, cx)
            });
            view.send_prompt(window, cx);
        });
    });
    view.update(cx, |view, _| {
        assert_eq!(
            view.queued
                .get(&b_session)
                .map(|queue| queue.iter().map(|p| p.text.as_str()).collect::<Vec<_>>()),
            Some(vec!["停止前排队"])
        );
        assert!(sent_prompt(view, "停止前排队").is_none());
    });

    view.update(cx, |view, cx| view.stop_workflow(cx));
    view.update(cx, |view, _| {
        let run = view.workflow_run.as_ref().expect("运行记录保留");
        assert_eq!(run.phase(), &WorkflowRunPhase::Cancelled);
        assert_eq!(
            last_sent_prompt(view, &b_session),
            Some(("claude-code".to_string(), "停止前排队".to_string())),
            "闸门停止后空闲会话的排队消息应被派发"
        );
        assert!(user_text_present(view, &b_session, "停止前排队"));
        assert!(view.queued.get(&b_session).is_none_or(|q| q.is_empty()));
    });
}

/// 首页草稿会话的夹具：已加载、没有任何消息，`render_home` 接管主区。
fn home_session_fixture(
    dir: &tempfile::TempDir,
) -> (Workspace, Session, Session, Session, Session) {
    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let draft = Session::new(&workspace.id, "claude-code", "新会话");
    let mut older = Session::new(&workspace.id, "claude-code", "旧会话");
    older.updated_at = 10;
    let mut newer = Session::new(&workspace.id, "claude-code", "新会话");
    newer.updated_at = 30;
    let mut sibling = Session::new("other-ws", "codex", "隔壁项目");
    sibling.updated_at = 20;
    (workspace, draft, older, newer, sibling)
}

/// 首页（空草稿会话）隐藏会话顶栏与终端条；会话有消息后两者恢复。
#[gpui_kit::test]
fn home_hides_session_header_and_terminal_drawer_until_messages_exist(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
    let workspace_id = workspace.id.clone();
    let session_id = draft.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![draft],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert!(cx.debug_bounds("wb-home").is_some(), "空草稿会话应渲染首页");
    let greeting = cx.debug_bounds("wb-home-greeting").expect("问候语");
    let starline = cx.debug_bounds("wb-starline").expect("StarLine 星标");
    assert!(
        starline.size.width > px(0.0) && starline.center().x > greeting.right(),
        "StarLine 应贴在问候语右侧：starline {starline:?} greeting {greeting:?}"
    );
    assert!(
        cx.debug_bounds("wb-header-session-menu").is_none(),
        "首页不应显示会话顶栏"
    );
    assert!(
        cx.debug_bounds("wb-terminal-collapsed").is_none(),
        "首页不应显示终端条"
    );

    // 会话有第一条消息后：首页退出，顶栏与终端条回来。
    view.update(cx, |view, cx| {
        let chat = view.chats.get_mut(&session_id).expect("会话已注入");
        chat.push_user("你好".to_string());
        view.statuses
            .insert(session_id.clone(), SessionStatus::Running);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-home").is_none(), "有消息后不再渲染首页");
    assert!(
        cx.debug_bounds("wb-header-session-menu").is_some(),
        "有消息后会话顶栏应恢复"
    );
    open_session_menu(cx);
    assert!(
        cx.debug_bounds("wb-header-delegate-slot").is_some(),
        "有消息后会话顶栏的委派入口应在会话操作菜单里恢复"
    );
    assert!(
        cx.debug_bounds("wb-terminal-collapsed").is_none(),
        "终端未打开时底部不应常驻折叠条（由顶栏 `>_` 或 `⌘J` 按需唤出）"
    );
}

/// 「继续会话」Pickup：只列真实可继续会话（排除当前草稿），点击折叠按钮后
/// 高度收起到 0 并卸载行，再点展开恢复。
#[gpui_kit::test]
fn home_pickup_lists_real_sessions_and_folds_to_zero(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let (workspace, draft, older, newer, sibling) = home_session_fixture(&dir);
    let workspace_id = workspace.id.clone();
    let session_id = draft.id.clone();
    let resumed_id = newer.id.clone();
    let mut other_ws = Workspace::new(
        "other-ws",
        dir.path().join("other-ws").to_string_lossy().to_string(),
    );
    other_ws.updated_at = 20;
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![
            WorkspaceNode {
                workspace,
                sessions: vec![draft, older, newer],
            },
            WorkspaceNode {
                workspace: other_ws,
                sessions: vec![sibling],
            },
        ];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let section = cx.debug_bounds("wb-pickup").expect("Pickup 应渲染");
    assert!(section.size.width > px(0.0) && section.size.height > px(0.0));
    // 三个真实会话（两个本工作区 + 一个隔壁）都在，当前草稿不在。
    let row0 = cx.debug_bounds("wb-pickup-row-0").expect("第一行");
    let row1 = cx.debug_bounds("wb-pickup-row-1").expect("第二行");
    let row2 = cx.debug_bounds("wb-pickup-row-2").expect("第三行");
    assert!(
        cx.debug_bounds("wb-pickup-row-3").is_none(),
        "草稿不该列进 Pickup（共 4 个会话，只有 3 个真实可继续）"
    );
    assert!(
        row0.top() < row1.top() && row1.top() < row2.top(),
        "按最近活动倒序"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.nodes.len()),
        2,
        "跨工作区收集"
    );

    let expanded = cx.debug_bounds("wb-pickup-body").expect("Pickup 主体");
    // 主体只含行列表：3 行 = 3*36 + 2*2 = 112px，不含标题行（24px）。
    assert!(
        (expanded.size.height - px(112.0)).abs() <= px(1.0),
        "展开态高度应只按行算（112px）：{:?}",
        expanded.size
    );

    // 点折叠：立刻进入折叠态（仍在播高度动画），播完高度归零并卸载行。
    let toggle = cx.debug_bounds("wb-pickup-toggle").expect("折叠按钮");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.home.pickup_collapsed()),
        "点击后应进入折叠态"
    );
    // 折叠动画 320ms：等它播完（状态机读 std::time::Instant）。
    std::thread::sleep(std::time::Duration::from_millis(360));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let folded = cx
        .debug_bounds("wb-pickup-body")
        .expect("折叠后主体容器仍在");
    assert!(
        folded.size.height <= px(1.0),
        "折叠到位后高度应归零：{:?}",
        folded.size
    );
    assert!(
        cx.debug_bounds("wb-pickup-row-0").is_none(),
        "折叠到位后行应卸载"
    );

    // 再点展开：动画播完回到原高度，行重新出现。
    let toggle = cx.debug_bounds("wb-pickup-toggle").expect("折叠按钮");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(360));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(!view.read_with(cx, |view, _| view.home.pickup_collapsed()));
    let expanded = cx.debug_bounds("wb-pickup-body").expect("展开后主体");
    assert!(
        expanded.size.height > px(60.0),
        "展开后高度应恢复：{:?}",
        expanded.size
    );
    assert!(
        cx.debug_bounds("wb-pickup-row-0").is_some(),
        "展开后行应回来"
    );

    // 点第一行（最近活动的真实会话）即恢复该会话：切出首页。
    let row0 = cx.debug_bounds("wb-pickup-row-0").expect("第一行");
    cx.simulate_click(row0.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.active_session.clone()),
        Some(resumed_id),
        "点击 Pickup 行应切到该会话"
    );
    assert!(cx.debug_bounds("wb-home").is_none(), "恢复会话后应离开首页");
}

/// 首页文件拖拽：拖入时覆盖层出现，落下后消失，且附件走既有附件链路。
#[gpui_kit::test]
fn home_drop_overlay_appears_on_drag_and_attaches_dropped_files(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent};

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
    let workspace_id = workspace.id.clone();
    let session_id = draft.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![draft],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-home-drop").is_none(),
        "没有拖拽时不显示覆盖层"
    );

    let page = cx.debug_bounds("wb-home").expect("首页");
    let drop_at = page.center();
    // 平台拖入：文件拖拽被窗口转成内部拖拽，`drag_over` 样式求值时挂起覆盖层。
    cx.simulate_event(FileDropEvent::Entered {
        position: drop_at,
        paths: ExternalPaths::default(),
    });
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    assert!(
        view.read_with(cx, |view, _| view.home.drop_hover()),
        "拖入文件后应标记悬停"
    );
    assert!(
        cx.debug_bounds("wb-home-drop").is_some(),
        "拖入文件后应出现覆盖层"
    );

    // 落下（平台提交）：覆盖层消失，`on_drop` 走既有附件链路（空路径不附加）。
    cx.simulate_event(FileDropEvent::Submit { position: drop_at });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        !view.read_with(cx, |view, _| view.home.drop_hover()),
        "落下后悬停复位"
    );
    assert!(
        cx.debug_bounds("wb-home-drop").is_none(),
        "落下后覆盖层消失"
    );

    // 真实文件走同一条附加路径：落到 attached_files，输入卡出现芯片。
    let notes = dir.path().join("notes.md");
    std::fs::write(&notes, b"# notes").expect("写临时文件");
    let added = view.update(cx, |view, cx| view.attach_dropped_paths(vec![notes], cx));
    assert_eq!(added, 1);
    assert_eq!(
        view.read_with(cx, |view, _| view.attached_files.len()),
        1,
        "文件应附加到本条消息"
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let chips = cx
        .debug_bounds("wb-attachment-chips")
        .expect("附加成功后输入卡应出现文件芯片");
    let card = cx.debug_bounds("wb-composer").expect("Composer");
    assert!(
        chips.size.height > px(0.0) && chips.top() >= card.top() && chips.bottom() <= card.bottom(),
        "文件芯片应落在首页输入卡内：chips {chips:?} card {card:?}"
    );
}

/// 排队消息卡片：贴在 Composer 上方扇出，可单条删除。
#[gpui_kit::test]
fn queued_prompt_card_renders_above_composer_and_removes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let workspace = Workspace::new("tst", root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "claude-code", "会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("正在跑".to_string());
    chat.status = SessionStatus::Running;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        view.statuses
            .insert(session_id.clone(), SessionStatus::Running);
        view.queued.insert(
            session_id.clone(),
            std::collections::VecDeque::from([QueuedPrompt {
                id: 7,
                text: "下一条".to_string(),
                files: Vec::new(),
                images: Vec::new(),
            }]),
        );
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    // 排队卡片首帧带 A16 上浮入场（relative top 10px）：让动效收敛后再量静止布局。
    cx.executor().advance_clock(
        crate::motion::DURATION_QUEUE_FANOUT
            + crate::motion::QUEUE_CARD_STAGGER
            + std::time::Duration::from_millis(50),
    );
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let queue = cx.debug_bounds("wb-queue").expect("排队区应渲染");
    let card = cx.debug_bounds("wb-queue-card-7").expect("排队卡片");
    let composer = cx.debug_bounds("wb-composer").expect("Composer");
    assert!(queue.size.height > px(0.0));
    assert!(
        card.bottom() <= composer.top() + px(1.0),
        "排队卡片应在 Composer 上方：card {:?} composer {:?}",
        card,
        composer
    );

    // 暂停态（Stop / 回合出错后）：头部出现「继续发送」入口。
    view.update(cx, |view, cx| {
        view.queued_paused.insert(session_id.clone());
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-queue-resume").is_some(),
        "暂停态应出现继续发送按钮"
    );

    let remove = cx.debug_bounds("wb-queue-remove-7").expect("删除按钮");
    cx.simulate_click(remove.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| !view.queued.contains_key(&session_id)),
        "删除后队列应清空并移除空条目"
    );
    assert!(
        view.read_with(cx, |view, _| !view.queued_paused.contains(&session_id)),
        "队列清空后暂停标记一并清掉"
    );
    assert!(
        cx.debug_bounds("wb-queue").is_none(),
        "队列空了后排队长不渲染"
    );
}

/// 排队卡片的「立即引导」：点击下发 SteerPrompt；Delivered/Queued 摘掉本地队列，
/// NotRunning/失败保留队列走原有派发，并如实提示结果。
#[gpui_kit::test]
fn queued_prompt_steer_button_dispatches_and_handles_outcomes(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let (workspace, session) = view.update(cx, |view, _| {
        let store = view.store.as_ref().expect("测试用 store 应已打开");
        let workspace = store.add_workspace(&root).expect("添加工作区");
        let session = store.create_session(&workspace.id).expect("创建会话");
        (workspace, session)
    });
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("正在跑".to_string());
    chat.status = SessionStatus::Running;
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        view.statuses
            .insert(session_id.clone(), SessionStatus::Running);
        view.queued.insert(
            session_id.clone(),
            std::collections::VecDeque::from([QueuedPrompt {
                id: 7,
                text: "插话内容".to_string(),
                files: Vec::new(),
                images: Vec::new(),
            }]),
        );
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let steer = cx.debug_bounds("wb-queue-steer-7").expect("立即引导按钮");
    cx.simulate_click(steer.center(), Modifiers::default());
    assert!(
        view.read_with(cx, |view, _| view.sent_commands.iter().any(
            |command| matches!(
                command,
                EngineCmd::SteerPrompt { session_id: sid, text }
                    if sid == &session_id && text == "插话内容"
            )
        )),
        "点击立即引导应下发 SteerPrompt"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.pending_steer.get(&session_id).copied()),
        Some(7),
        "等待结果期间记录在途引导"
    );

    let notices = |cx: &mut VisualTestContext, session_id: &str| -> Vec<String> {
        view.read_with(cx, |view, _| {
            view.chats[session_id]
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Notice { text } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        })
    };
    let queued_ids = |cx: &mut VisualTestContext, session_id: &str| -> Vec<u64> {
        view.read_with(cx, |view, _| {
            view.queued
                .get(session_id)
                .map(|queue| queue.iter().map(|prompt| prompt.id).collect())
                .unwrap_or_default()
        })
    };

    // Delivered：引擎已接管，本地队列摘掉。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::SteerOutcome {
                session_id: sid.clone(),
                outcome: Some(SteerResult::Delivered {
                    request_id: RpcId::Number(1),
                }),
                error: None,
            }],
            cx,
        );
    });
    assert!(
        queued_ids(cx, &session_id).is_empty(),
        "Delivered 后应摘掉排队项"
    );
    assert!(view.read_with(cx, |view, _| view.pending_steer.is_empty()));
    assert!(notices(cx, &session_id)
        .iter()
        .any(|text| text.contains("已插话")));

    // Queued：引擎内部排队，本地同样摘掉，避免回合结束后重复发送。
    view.update(cx, |view, cx| {
        view.queued.insert(
            session_id.clone(),
            std::collections::VecDeque::from([QueuedPrompt {
                id: 8,
                text: "第二条插话".to_string(),
                files: Vec::new(),
                images: Vec::new(),
            }]),
        );
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let steer = cx.debug_bounds("wb-queue-steer-8").expect("立即引导按钮");
    cx.simulate_click(steer.center(), Modifiers::default());
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::SteerOutcome {
                session_id: sid.clone(),
                outcome: Some(SteerResult::Queued { position: 2 }),
                error: None,
            }],
            cx,
        );
    });
    assert!(
        queued_ids(cx, &session_id).is_empty(),
        "Queued 后应摘掉排队项"
    );
    assert!(notices(cx, &session_id)
        .iter()
        .any(|text| text.contains("第 2 位")));

    // NotRunning：保留队列，走原有排队行为，并如实提示未发送。
    view.update(cx, |view, cx| {
        view.queued.insert(
            session_id.clone(),
            std::collections::VecDeque::from([QueuedPrompt {
                id: 9,
                text: "第三条插话".to_string(),
                files: Vec::new(),
                images: Vec::new(),
            }]),
        );
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let steer = cx.debug_bounds("wb-queue-steer-9").expect("立即引导按钮");
    cx.simulate_click(steer.center(), Modifiers::default());
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::SteerOutcome {
                session_id: sid.clone(),
                outcome: Some(SteerResult::NotRunning),
                error: None,
            }],
            cx,
        );
    });
    assert_eq!(
        queued_ids(cx, &session_id),
        vec![9],
        "NotRunning 时保留排队项"
    );
    assert!(notices(cx, &session_id)
        .iter()
        .any(|text| text.contains("没有运行中的回合")));

    // 失败：保留队列，提示失败原因。
    view.update(cx, |view, cx| {
        view.queued.insert(
            session_id.clone(),
            std::collections::VecDeque::from([QueuedPrompt {
                id: 10,
                text: "第四条插话".to_string(),
                files: Vec::new(),
                images: Vec::new(),
            }]),
        );
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let steer = cx.debug_bounds("wb-queue-steer-10").expect("立即引导按钮");
    cx.simulate_click(steer.center(), Modifiers::default());
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::SteerOutcome {
                session_id: sid.clone(),
                outcome: None,
                error: Some("boom".to_string()),
            }],
            cx,
        );
    });
    assert_eq!(queued_ids(cx, &session_id), vec![10], "失败时保留排队项");
    assert!(notices(cx, &session_id)
        .iter()
        .any(|text| text.contains("插话失败：boom")));

    // 带附件的排队消息不提供引导入口（SteerPrompt 只携带文本）。
    view.update(cx, |view, cx| {
        view.queued.insert(
            session_id.clone(),
            std::collections::VecDeque::from([QueuedPrompt {
                id: 11,
                text: "带附件".to_string(),
                files: vec![AttachedFile {
                    relative: "a.txt".to_string(),
                    uri: "file:///a.txt".to_string(),
                    mime: None,
                }],
                images: Vec::new(),
            }]),
        );
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-queue-steer-11").is_none(),
        "带附件的排队消息不显示立即引导"
    );
}

/// 顶栏「原生分叉」：点击下发 ForkSession；ForkOutcome 如实提示路径 / 错误，
/// 运行中拒绝并提示；本地消息分叉仍保留为回退。
#[gpui_kit::test]
fn native_fork_button_dispatches_and_surfaces_outcome(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("tst");
    std::fs::create_dir_all(&root).expect("工作区目录");
    let (workspace, session) = view.update(cx, |view, _| {
        let store = view.store.as_ref().expect("测试用 store 应已打开");
        let workspace = store.add_workspace(&root).expect("添加工作区");
        let session = store.create_session(&workspace.id).expect("创建会话");
        (workspace, session)
    });
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("已有内容".to_string());
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        view.statuses
            .insert(session_id.clone(), SessionStatus::Idle);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    open_session_menu(cx);
    let fork = cx
        .debug_bounds("wb-header-native-fork")
        .expect("原生分叉项应在会话操作菜单里");
    cx.simulate_click(fork.center(), Modifiers::default());
    assert!(
        view.read_with(cx, |view, _| view.sent_commands.iter().any(
            |command| matches!(
                command,
                EngineCmd::ForkSession {
                    session_id: sid,
                    external_path: None,
                    seed: None,
                    auto_seed: false,
                } if sid == &session_id
            )
        )),
        "点击原生分叉应下发 ForkSession"
    );
    assert!(view.read_with(cx, |view, _| view.pending_fork.contains(&session_id)));

    let notices = |cx: &mut VisualTestContext, session_id: &str| -> Vec<String> {
        view.read_with(cx, |view, _| {
            view.chats[session_id]
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::Notice { text } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        })
    };

    // 原生路径成功：如实提示方法与新会话 id。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::ForkOutcome {
                session_id: sid.clone(),
                outcome: Some(ForkResult {
                    session_id: "agent-fork-1".to_string(),
                    method: ForkMethod::Native,
                    seed_prompt: None,
                }),
                error: None,
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |view, _| view.pending_fork.is_empty()));
    assert!(notices(cx, &session_id)
        .iter()
        .any(|text| text.contains("原生 Fork") && text.contains("agent-fork-1")));

    // 降级路径：如实提示方法，种子未发送也要说明。
    view.update(cx, |view, cx| view.fork_session_native(cx));
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::ForkOutcome {
                session_id: sid.clone(),
                outcome: Some(ForkResult {
                    session_id: "agent-fork-2".to_string(),
                    method: ForkMethod::NewSessionWithSeed,
                    seed_prompt: Some("seed".to_string()),
                }),
                error: None,
            }],
            cx,
        );
    });
    assert!(notices(cx, &session_id).iter().any(|text| {
        text.contains("新会话 + 摘要种子") && text.contains("种子提示词未发送")
    }));

    // 失败：提示原因并指向本地消息分叉回退。
    view.update(cx, |view, cx| view.fork_session_native(cx));
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::ForkOutcome {
                session_id: sid.clone(),
                outcome: None,
                error: Some("boom".to_string()),
            }],
            cx,
        );
    });
    assert!(notices(cx, &session_id)
        .iter()
        .any(|text| text.contains("分叉失败：boom") && text.contains("复制本地历史")));

    // 运行中：不发 ForkSession，提示先停止或等待结束。
    view.update(cx, |view, cx| {
        view.sent_commands.clear();
        view.chats.get_mut(&session_id).expect("chat").status = SessionStatus::Running;
        view.statuses
            .insert(session_id.clone(), SessionStatus::Running);
        view.fork_session_native(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.sent_commands.is_empty()),
        "运行中不得下发 ForkSession"
    );
    assert!(notices(cx, &session_id)
        .iter()
        .any(|text| text.contains("当前回合仍在运行")));
}

#[test]
fn full_access_modes_are_alert_and_skipped_by_shift_tab() {
    let choice = |id: &str, name: &str| SessionChoice {
        id: id.to_string(),
        name: name.to_string(),
    };
    assert!(is_full_access_look("full-access"));
    assert!(is_full_access_look("danger-full-access"));
    assert!(is_full_access_look("bypassPermissions"));
    assert!(is_full_access_look("danger-full-access-ask"));
    assert!(!is_full_access_look("ask"));
    assert!(!is_full_access_look("auto"));

    let choices = vec![
        choice("ask", "询问"),
        choice("auto", "自动"),
        choice("full-access", "完全访问"),
    ];
    assert_eq!(
        next_mode(&choices, Some("ask")).as_deref(),
        Some("auto"),
        "从询问切到自动，跳过完全访问"
    );
    assert_eq!(
        next_mode(&choices, Some("auto")).as_deref(),
        Some("ask"),
        "从自动回到询问，跳过完全访问"
    );
    assert_eq!(
        next_mode(&choices, Some("full-access")).as_deref(),
        Some("ask"),
        "当前在完全访问时下一步离开它"
    );
    assert_eq!(
        next_mode(&choices, None).as_deref(),
        Some("ask"),
        "未选模式时从第一个非完全访问开始"
    );
    assert_eq!(
        next_mode(&[choice("ask", "询问")], Some("ask")),
        None,
        "只有一个可选模式时不循环"
    );
}

/// 模式展示名：已知 id 映射 Kettu 风格中文，未知 id 保留自报名或原始 id；
/// 原始 id 仍用于完全访问判定与 Shift+Tab 循环。
#[test]
fn mode_labels_map_known_ids_to_chinese_and_preserve_unknown() {
    let label = |id: &str| mode_choice_label(&[], Some(id), "默认模式");
    for id in [
        "full-access",
        "danger-full-access",
        "bypassPermissions",
        "agent-full-access",
        "dangerously-skip-permissions",
        "yolo",
    ] {
        assert_eq!(label(id), "完全访问", "{id} 应显示为完全访问");
        assert!(is_full_access_look(id), "{id} 仍应保留警示外观");
    }
    assert_eq!(label("danger-full-access-ask"), "完全访问（按需审批）");
    assert_eq!(label("ask"), "询问");
    assert_eq!(label("auto"), "自动");
    assert_eq!(label("acceptEdits"), "自动接受编辑");
    assert_eq!(label("accept-edits"), "自动接受编辑");
    assert_eq!(label("plan"), "规划");
    assert_eq!(label("read-only"), "只读");
    assert_eq!(label("workspace-write"), "工作区访问");
    assert_eq!(label("default"), "默认");

    // 未知 id 保留 Agent 自报名字，再退回原始 id；缺省仍是「默认模式」。
    let custom = SessionChoice {
        id: "custom-mode".to_string(),
        name: "自定义模式".to_string(),
    };
    assert_eq!(
        mode_choice_label(
            std::slice::from_ref(&custom),
            Some("custom-mode"),
            "默认模式"
        ),
        "自定义模式"
    );
    assert_eq!(
        mode_choice_label(&[custom], Some("unknown-mode"), "默认模式"),
        "unknown-mode"
    );
    assert_eq!(mode_choice_label(&[], None, "默认模式"), "默认模式");
    // 已知 id 即使 Agent 自报英文名也显示中文，但原始 id 保持不变。
    let bypass = SessionChoice {
        id: "bypassPermissions".to_string(),
        name: "Bypass permissions".to_string(),
    };
    assert_eq!(mode_option_label(&bypass), "完全访问");
    assert_eq!(bypass.id, "bypassPermissions");
    assert!(is_full_access_look(&bypass.id));
}

/// 助手 Markdown 行内代码：深色主题下必须使用主题 surface 底 + 正文色，
/// 不能沿用 `TextViewStyle::default()` 的浅色 accent 底（白底白字）；
/// 代码块样式保持原有设定。
#[test]
fn assistant_markdown_inline_code_uses_theme_surface_and_foreground() {
    let palette = crate::plugins::renderer::TokenPalette {
        foreground: gpui_kit::hsla(0.0, 0.0, 0.96, 1.0),
        muted: gpui_kit::hsla(0.0, 0.0, 0.62, 1.0),
        primary: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
        accent: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
        border: gpui_kit::hsla(0.0, 0.0, 0.28, 1.0),
        success: gpui_kit::hsla(0.35, 0.6, 0.55, 1.0),
        warning: gpui_kit::hsla(0.12, 0.8, 0.6, 1.0),
        danger: gpui_kit::hsla(0.0, 0.7, 0.6, 1.0),
        surface: gpui_kit::hsla(0.0, 0.0, 0.20, 1.0),
        background: gpui_kit::hsla(0.0, 0.0, 0.12, 1.0),
    };
    let typography =
        crate::theme_bridge::typography(&melody_core::appearance::AppearanceSettings::default());
    let style = assistant_markdown_style(&palette, true, &typography, false);
    let inline = style.inline_code();
    assert_eq!(
        inline.background_color,
        Some(palette.surface.alpha(0.75)),
        "行内代码底色应改用主题 surface"
    );
    assert_eq!(
        inline.color,
        Some(palette.foreground),
        "行内代码文字应使用正文色"
    );
    assert_ne!(
        inline.background_color,
        TextViewStyle::default().inline_code().background_color,
        "不能再沿用默认浅色 accent 底"
    );
    assert_eq!(
        style.code_background(),
        palette.surface.alpha(0.45),
        "代码块底色保持原设定"
    );
    assert_eq!(
        style.code_block().padding.top,
        Some(gpui_kit::px(32.).into()),
        "代码块顶部对齐 Kettu --code-block-header-height: 32px"
    );
    assert!(style.is_dark());
}

/// 助手 Markdown 排版对齐 Kettu：标题比例 / 字重、行内代码 0.8667em、
/// 代码块 12px/1.7、表格与引用块 13px。
#[test]
fn assistant_markdown_style_matches_kettu_typography() {
    let palette = crate::plugins::renderer::TokenPalette {
        foreground: gpui_kit::hsla(0.0, 0.0, 0.96, 1.0),
        muted: gpui_kit::hsla(0.0, 0.0, 0.62, 1.0),
        primary: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
        accent: gpui_kit::hsla(0.58, 0.7, 0.62, 1.0),
        border: gpui_kit::hsla(0.0, 0.0, 0.28, 1.0),
        success: gpui_kit::hsla(0.35, 0.6, 0.55, 1.0),
        warning: gpui_kit::hsla(0.12, 0.8, 0.6, 1.0),
        danger: gpui_kit::hsla(0.0, 0.7, 0.6, 1.0),
        surface: gpui_kit::hsla(0.0, 0.0, 0.20, 1.0),
        background: gpui_kit::hsla(0.0, 0.0, 0.12, 1.0),
    };
    let typography =
        crate::theme_bridge::typography(&melody_core::appearance::AppearanceSettings::default());
    let style = assistant_markdown_style(&palette, true, &typography, false);
    let body = typography.thread_prose_size;
    assert_eq!(body, 14.0);
    assert_eq!(
        style.heading(1).text.font_size,
        Some(px(body * 1.3333).into())
    );
    assert_eq!(
        style.heading(1).text.font_weight,
        Some(gpui_kit::FontWeight::BOLD)
    );
    assert_eq!(style.heading(2).text.font_size, Some(px(body * 1.1).into()));
    assert_eq!(
        style.heading(2).text.font_weight,
        Some(gpui_kit::FontWeight::SEMIBOLD)
    );
    assert_eq!(style.heading(3).text.font_size, Some(px(body).into()));
    assert_eq!(
        style.heading(3).text.font_weight,
        Some(gpui_kit::FontWeight::SEMIBOLD)
    );
    assert_eq!(
        style.inline_code_style().text.font_size,
        Some(px(body * 0.8667).into())
    );
    assert_eq!(
        style.code_block().text.font_size,
        Some(px(typography.code_size).into())
    );
    assert_eq!(
        style.code_block().text.line_height,
        Some(gpui_kit::relative(typography.code_line_height))
    );
    assert_eq!(style.table_cell().text.font_size, Some(px(13.).into()));
    assert_eq!(style.table_head().text.font_size, Some(px(13.).into()));
    assert_eq!(
        style.table_head().text.font_weight,
        Some(gpui_kit::FontWeight::MEDIUM)
    );
    assert_eq!(
        style.blockquote_style().text.font_size,
        Some(px(13.).into())
    );
}

/// 首页离开过渡：首条消息发出后的 180ms 内仍渲染首页（标题 / 胶囊淡出），
/// 过渡结束后切到对话流；减弱动态效果时不进入过渡。
#[gpui_kit::test]
fn home_leaving_transition_holds_home_then_switches_to_chat(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let (workspace, draft, _older, _newer, _sibling) = home_session_fixture(&dir);
    let workspace_id = workspace.id.clone();
    let session_id = draft.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![draft],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-home").is_some(), "先进入首页");

    // 模拟首条消息已落到对话流，并开始离开过渡。
    view.update(cx, |view, cx| {
        let chat = view.chats.get_mut(&session_id).expect("会话已注入");
        chat.push_user("你好".to_string());
        view.statuses
            .insert(session_id.clone(), SessionStatus::Running);
        view.home.begin_leaving(&session_id, Instant::now(), false);
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-home").is_some(),
        "离开过渡期间首页仍在，标题与胶囊淡出"
    );
    assert!(
        cx.debug_bounds("wb-home-greeting").is_some(),
        "离开过渡期间问候语仍挂载"
    );

    std::thread::sleep(std::time::Duration::from_millis(200));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-home").is_none(), "180ms 后应切到对话流");
    assert!(cx.debug_bounds("wb-chat").is_some(), "过渡结束后渲染对话流");
}

fn agent_summary(id: &str, name: &str) -> AgentSummary {
    AgentSummary {
        id: id.to_string(),
        name: name.to_string(),
        description: String::new(),
        installed: true,
        version: None,
        managed_version: None,
        acp: AgentAcpState::Ready,
        acp_note: None,
        install_hint: None,
        distribution: None,
    }
}

fn run_git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .expect("运行 git");
    assert!(status.success(), "git {args:?} 失败");
}

fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("仓库目录");
    run_git(dir, &["init", "-q"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
    run_git(dir, &["config", "user.name", "Test"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("写文件");
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-q", "-m", "init"]);
}

/// 消息行上的分叉：按消息 id 截断复制到同工作区的新会话并立即打开。
#[gpui_kit::test]
fn fork_session_at_message_copies_history_and_opens_new_session(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config_root = dir.path().join("config");
    let config = ConfigStore::new(config_root.clone());
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("repo");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let source = Session::new(&workspace.id, "claude-code", "原会话");
    let db = handoff::open_workbench_db(&workbench_db_path(&config_root)).expect("打开数据库");
    agents_db::SessionRepo::new(db.clone())
        .insert(&source)
        .expect("写入会话");
    let mut first = Message::new(&source.id, MessageRole::User, "第一条");
    first.created_at = 1;
    let mut second = Message::new(&source.id, MessageRole::Assistant, "第二条");
    second.created_at = 2;
    let mut third = Message::new(&source.id, MessageRole::User, "第三条");
    third.created_at = 3;
    let third_id = third.id.clone();
    MessageRepo::new(db.clone())
        .insert_many(&[first.clone(), second.clone(), third])
        .expect("写入消息");

    let source_id = source.id.clone();
    let workspace_id = workspace.id.clone();
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(source_id.clone());
        view.draft_session = None;
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.blocks.push(Block::User {
            text: "第一条".to_string(),
            message_id: Some(first.id.clone()),
            created_at: None,
        });
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "第二条".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: Some(second.id.clone()),
            created_at: None,
        }));
        chat.blocks.push(Block::User {
            text: "第三条".to_string(),
            message_id: Some(third_id),
            created_at: None,
        });
        view.chats.insert(source_id.clone(), chat);
        view.fork_session_at_block(1, cx);
    });

    let fork_id = view
        .read_with(cx, |view, _| view.active_session.clone())
        .expect("分叉后应有活动会话");
    assert_ne!(fork_id, source_id, "分叉应打开新会话");
    let nodes = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")
    });
    let sessions = &nodes[0].sessions;
    assert_eq!(sessions.len(), 2, "同工作区应多出一个分叉会话");
    let fork = sessions
        .iter()
        .find(|session| session.id == fork_id)
        .expect("分叉会话已落库");
    assert_eq!(fork.title, "原会话 · 分叉");
    assert_eq!(fork.workspace_id, workspace.id);
    assert!(fork.parent_session_id.is_none(), "分叉不能写成委托子会话");

    let copied = MessageRepo::new(db.clone())
        .list_page(&fork_id, 0, 10)
        .expect("读取分叉消息");
    assert_eq!(copied.len(), 2, "只复制到被点的那条消息为止");
    assert_eq!(copied[0].content_md, "第一条");
    assert_eq!(copied[1].content_md, "第二条");
    let original = MessageRepo::new(db)
        .list_page(&source_id, 0, 10)
        .expect("读取原消息");
    assert_eq!(original.len(), 3, "原会话消息保持不变");
}

/// 被点的实时块还没落库（流式中的助手回复）：给出「尚未保存」提示，
/// 不静默少复制消息，也不新建空壳会话。
#[gpui_kit::test]
fn fork_session_reports_unpersisted_live_block(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config_root = dir.path().join("config");
    let config = ConfigStore::new(config_root.clone());
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("repo");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let source = Session::new(&workspace.id, "claude-code", "原会话");
    let db = handoff::open_workbench_db(&workbench_db_path(&config_root)).expect("打开数据库");
    agents_db::SessionRepo::new(db.clone())
        .insert(&source)
        .expect("写入会话");
    let mut first = Message::new(&source.id, MessageRole::User, "第一条");
    first.created_at = 1;
    let mut second = Message::new(&source.id, MessageRole::Assistant, "第二条");
    second.created_at = 2;
    MessageRepo::new(db.clone())
        .insert_many(&[first.clone(), second.clone()])
        .expect("写入消息");

    let source_id = source.id.clone();
    let workspace_id = workspace.id.clone();
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(source_id.clone());
        view.draft_session = None;
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.blocks.push(Block::User {
            text: "第一条".to_string(),
            message_id: Some(first.id.clone()),
            created_at: None,
        });
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "第二条".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: Some(second.id.clone()),
            created_at: None,
        }));
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "流式中的回复".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: true,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
        view.chats.insert(source_id.clone(), chat);
        view.fork_session_at_block(2, cx);
    });

    assert_eq!(
        view.read_with(cx, |view, _| view.active_session.clone()),
        Some(source_id.clone()),
        "未落库时不应切换会话"
    );
    let nodes = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")
    });
    assert_eq!(nodes[0].sessions.len(), 1, "失败时不能留下空壳会话");
    view.read_with(cx, |view, _| {
        let chat = view.chats.get(&source_id).expect("会话");
        assert!(
            chat.blocks.iter().any(|block| matches!(
                block,
                Block::Notice { text } if text.contains("尚未保存")
            )),
            "应提示这条消息尚未保存"
        );
    });
}

/// 超过 500 条消息的会话：实时块分叉取最近 500 条历史 + 实时消息，
/// 不能退化成最老的 500 条。
#[gpui_kit::test]
fn fork_session_long_session_uses_recent_tail(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config_root = dir.path().join("config");
    let config = ConfigStore::new(config_root.clone());
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("repo");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let source = Session::new(&workspace.id, "claude-code", "超长会话");
    let db = handoff::open_workbench_db(&workbench_db_path(&config_root)).expect("打开数据库");
    agents_db::SessionRepo::new(db.clone())
        .insert(&source)
        .expect("写入会话");
    let repo = MessageRepo::new(db.clone());
    let mut seeded = Vec::with_capacity(601);
    for index in 1..=600 {
        let mut message = Message::new(
            &source.id,
            if index % 2 == 0 {
                MessageRole::Assistant
            } else {
                MessageRole::User
            },
            format!("第 {index} 条"),
        );
        message.created_at = index;
        seeded.push(message);
    }
    let mut live = Message::new(&source.id, MessageRole::User, "第 601 条");
    live.created_at = 601;
    seeded.push(live);
    repo.insert_many(&seeded).expect("写入消息");

    let source_id = source.id.clone();
    let workspace_id = workspace.id.clone();
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(source_id.clone());
        view.draft_session = None;
        let mut chat = ChatState::new();
        chat.loaded = true;
        // 视图只加载最近 500 条历史（第 101..600 条），再追加一条实时块。
        for message in &seeded[100..600] {
            chat.blocks.push(Block::User {
                text: message.content_md.clone(),
                message_id: Some(message.id.clone()),
                created_at: None,
            });
        }
        chat.blocks.push(Block::User {
            text: "第 601 条".to_string(),
            message_id: None,
            created_at: None,
        });
        view.chats.insert(source_id.clone(), chat);
        view.fork_session_at_block(500, cx);
    });

    let fork_id = view
        .read_with(cx, |view, _| view.active_session.clone())
        .expect("分叉后应有活动会话");
    assert_ne!(fork_id, source_id);
    assert_eq!(
        repo.count(&fork_id).expect("统计分叉消息"),
        501,
        "应复制最近 500 条历史 + 1 条实时消息"
    );
    let first_page = repo.list_page(&fork_id, 0, 500).expect("第一页");
    assert_eq!(
        first_page[0].content_md, "第 101 条",
        "不能复制最老的 500 条"
    );
    assert_eq!(first_page[499].content_md, "第 600 条");
    let last_page = repo.list_page(&fork_id, 500, 500).expect("第二页");
    assert_eq!(last_page.len(), 1);
    assert_eq!(last_page[0].content_md, "第 601 条");
}

/// 存储不可用时，分叉给出明确提示而不是静默失败。
#[gpui_kit::test]
fn fork_session_reports_error_when_store_unavailable(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    let workspace = Workspace::new("tst", "/tmp/tst");
    let session = Session::new(&workspace.id, "workbench", "原会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.push_user("你好".to_string());
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        view.fork_session_at_block(0, cx);
    });
    view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(
            chat.blocks.iter().any(|block| matches!(
                block,
                Block::Notice { text } if text.contains("存储不可用")
            )),
            "存储不可用时应给出明确提示"
        );
    });
}

/// 交接：选另一个 Agent 预设，新建会话并把当前对话上下文作为提示词发送。
#[gpui_kit::test]
fn handoff_to_agent_creates_session_with_context_prompt(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("repo");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let source = Session::new(&workspace.id, "agent-a", "原会话");
    let source_id = source.id.clone();
    let workspace_id = workspace.id.clone();
    view.update(cx, |view, cx| {
        view.store
            .as_ref()
            .expect("store")
            .insert_session(&source)
            .expect("写入会话");
        view.reload(cx);
        view.agents = vec![
            agent_summary("agent-a", "Agent A"),
            agent_summary("agent-b", "Agent B"),
        ];
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("agent-a".to_string())
        });
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(source_id.clone());
        view.draft_session = None;
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("帮我修登录".to_string());
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: "登录走 OAuth".to_string(),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
        view.chats.insert(source_id.clone(), chat);
    });

    let handed = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.handoff_to_agent("agent-b".to_string(), window, cx)
        })
    });
    assert!(handed, "有对话内容时应成功交接");
    let new_id = view
        .read_with(cx, |view, _| view.active_session.clone())
        .expect("交接后应有活动会话");
    assert_ne!(new_id, source_id, "交接应打开新会话");
    view.read_with(cx, |view, cx| {
        let chat = view.chats.get(&new_id).expect("新会话入表");
        let prompt = chat
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .expect("交接提示词应进入对话流");
        assert!(prompt.contains("你正在接手另一个 Agent 的会话"));
        assert!(prompt.contains("帮我修登录"));
        assert!(prompt.contains("登录走 OAuth"));
        assert_eq!(chat.status, SessionStatus::Running);
        assert_eq!(
            view.composer_agent_id(cx),
            "agent-b",
            "新会话应使用目标 Agent"
        );
    });
    let nodes = view.update(cx, |view, _| {
        view.store.as_ref().expect("store").list().expect("列表")
    });
    let sessions = &nodes[0].sessions;
    assert_eq!(sessions.len(), 2, "交接后应多出一个会话");
    let created = sessions
        .iter()
        .find(|session| session.id == new_id)
        .expect("交接会话已落库");
    assert_eq!(created.title, "原会话 · 交接");
}

/// 空对话没有可交接的内容：不新建会话，给出提示。
#[gpui_kit::test]
fn handoff_without_conversation_reports_error(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    let workspace_root = dir.path().join("repo");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session = Session::new(&workspace.id, "agent-a", "空会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.draft_session = None;
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.chats.insert(session_id.clone(), chat);
    });
    let handed = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.handoff_to_agent("agent-b".to_string(), window, cx)
        })
    });
    assert!(!handed, "空对话不应交接");
    assert_eq!(
        view.read_with(cx, |view, _| view.active_session.clone()),
        Some(session_id.clone())
    );
    view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(chat.blocks.iter().any(|block| matches!(
            block,
            Block::Notice { text } if text.contains("还没有可交接的内容")
        )));
    });
}

/// 非 Git 工作区：拒绝创建 Worktree 并说明原因。
#[gpui_kit::test]
fn new_session_in_new_worktree_rejects_non_git_workspace(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    let plain_root = dir.path().join("plain");
    std::fs::create_dir_all(&plain_root).expect("普通目录");
    let plain = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&plain_root)
            .expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(plain.id.clone());
        view.active_session = None;
        view.draft_session = None;
        view.ensure_draft_session(cx);
        assert!(!view.new_session_in_new_worktree(cx));
        assert!(view.pending_worktree.is_none());
    });
    let session_id = view
        .read_with(cx, |view, _| view.active_session.clone())
        .expect("草稿会话");
    view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(chat.blocks.iter().any(|block| matches!(
            block,
            Block::Notice { text } if text.contains("不是 Git 仓库")
        )));
    });
}

/// 先到的 Worktrees 列表（目录还不存在）不算创建完成；失败时清掉等待状态。
#[gpui_kit::test]
fn worktree_result_waits_for_directory_and_clears_on_error(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    let workspace = Workspace::new("repo", "/tmp/repo");
    let session = Session::new(&workspace.id, "workbench", "原会话");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let missing = dir.path().join("repo-worktree-1");
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("你好".to_string());
        view.chats.insert(session_id.clone(), chat);
        view.pending_worktree = Some(missing.clone());
        view.apply_engine_events(
            vec![EngineEvent::Git(GitOutcome::Worktrees {
                root: "/tmp/repo".to_string(),
                entries: Vec::new(),
            })],
            cx,
        );
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.pending_worktree.clone()),
        Some(missing),
        "目录还没出现时不能把列表响应当成创建完成"
    );
    assert_eq!(view.read_with(cx, |view, _| view.nodes.len()), 1);

    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::WorkspaceError {
                action: "新建 Worktree".to_string(),
                message: "分支已存在".to_string(),
            }],
            cx,
        );
    });
    assert!(view.read_with(cx, |view, _| view.pending_worktree.is_none()));
    view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话");
        assert!(chat.blocks.iter().any(|block| matches!(
            block,
            Block::Notice { text } if text.contains("新建 Worktree 失败")
        )));
    });
}

/// 端到端：真实 Git 仓库里点「新 Worktree 会话」，引擎建好 Worktree 后
/// 自动注册工作区并在该目录开会话。
#[gpui_kit::test]
fn new_session_in_new_worktree_creates_worktree_and_session(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let repo_root = dir.path().join("repo");
    init_git_repo(&repo_root);
    let repo = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("store")
            .add_workspace(&repo_root)
            .expect("添加工作区")
    });
    view.update(cx, |view, cx| {
        view.reload(cx);
        view.active_workspace = Some(repo.id.clone());
        view.active_session = None;
        view.draft_session = None;
        view.ensure_draft_session(cx);
        assert!(view.new_session_in_new_worktree(cx));
    });
    let target = view
        .read_with(cx, |view, _| view.pending_worktree.clone())
        .expect("应记录待创建的 Worktree 目录");
    assert_eq!(target, dir.path().join("repo-worktree-1"));
    // 创建结果回来前重复点击：不重复发命令，保留原目标。
    view.update(cx, |view, cx| {
        assert!(!view.new_session_in_new_worktree(cx));
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.pending_worktree.clone()),
        Some(target.clone()),
        "重复点击不应改掉待创建目标"
    );

    let mut created = false;
    for _ in 0..80 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        if view.read_with(cx, |view, _| view.nodes.len()) >= 2 {
            created = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(created, "引擎应在超时前建好 Worktree 并注册工作区");
    assert!(target.join(".git").exists(), "Worktree 目录应真实存在");
    assert!(view.read_with(cx, |view, _| view.pending_worktree.is_none()));

    let nodes = view.read_with(cx, |view, _| view.nodes.clone());
    let worktree_node = nodes
        .iter()
        .find(|node| node.workspace.root_path == target.to_string_lossy())
        .expect("Worktree 应注册为独立工作区");
    assert_eq!(
        view.read_with(cx, |view, _| view.active_workspace.clone()),
        Some(worktree_node.workspace.id.clone())
    );
    let active_session = view
        .read_with(cx, |view, _| view.active_session.clone())
        .expect("应在 Worktree 里开新会话");
    assert!(
        view.read_with(cx, |view, _| {
            view.draft_session
                .as_ref()
                .is_some_and(|draft| draft.id == active_session)
        }),
        "新会话应是 Worktree 工作区里的草稿"
    );
}

#[test]
fn mcp_server_configs_maps_enabled_stdio_and_remote_servers() {
    use super::mcp_server_configs;
    use melody_core::config::{McpServerSettings, McpServerTransport};
    use melody_engine::types::McpTransport;

    let servers = vec![
        McpServerSettings {
            id: "mcp-1".to_string(),
            name: "Files".to_string(),
            transport: McpServerTransport::Stdio,
            command: " npx ".to_string(),
            args: vec!["-y".to_string(), "server".to_string()],
            env: std::collections::BTreeMap::from([("TOKEN".to_string(), "abc".to_string())]),
            url: String::new(),
            enabled: true,
        },
        McpServerSettings {
            id: "mcp-2".to_string(),
            name: "Docs".to_string(),
            transport: McpServerTransport::Http,
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: "https://docs.example.com/mcp".to_string(),
            enabled: true,
        },
        McpServerSettings {
            id: "mcp-3".to_string(),
            name: "Off".to_string(),
            transport: McpServerTransport::Sse,
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: "https://off.example.com/sse".to_string(),
            enabled: false,
        },
        McpServerSettings {
            id: "mcp-4".to_string(),
            name: "Broken".to_string(),
            transport: McpServerTransport::Stdio,
            command: "   ".to_string(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: String::new(),
            enabled: true,
        },
    ];
    let configs = mcp_server_configs(&servers);
    assert_eq!(configs.len(), 2);
    assert_eq!(configs[0].name, "Files");
    assert_eq!(configs[0].command.as_deref(), Some("npx"));
    assert_eq!(
        configs[0].args,
        vec!["-y".to_string(), "server".to_string()]
    );
    assert_eq!(configs[0].env.len(), 1);
    assert_eq!(configs[0].env[0].name, "TOKEN");
    assert_eq!(configs[0].env[0].value, "abc");
    assert_eq!(configs[1].name, "Docs");
    assert_eq!(configs[1].transport, McpTransport::Http);
    assert_eq!(
        configs[1].url.as_deref(),
        Some("https://docs.example.com/mcp")
    );
}

/// 顶栏「导入会话」入口打开右侧面板；扫描结果渲染成列表行与导入按钮。
#[gpui_kit::test]
fn import_panel_opens_from_header_and_lists_transcripts(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    open_session_menu(cx);
    let header_button = cx
        .debug_bounds("wb-header-import-sessions")
        .expect("会话操作菜单应有导入会话入口");
    // 预置 scanning，避免测试真的扫描本机 home。
    view.update(cx, |view, _| view.import_state.scanning = true);
    cx.simulate_click(header_button.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.import_open),
        "点击导入会话应打开面板"
    );
    let panel = cx.debug_bounds("wb-import-panel").expect("导入面板未打开");
    assert!(
        (panel.right() - px(WINDOW_W)).abs() <= px(1.0),
        "导入面板被挤出窗口：{panel:?}"
    );

    view.update(cx, |view, cx| {
        view.import_state.scanning = false;
        view.import_state.loaded = true;
        view.import_state.transcripts = vec![agents_acp::ImportedTranscript {
            agent_id: "claude-code".to_string(),
            source_path: std::path::PathBuf::from("/tmp/external/session.jsonl"),
            title: "外部会话".to_string(),
            updated_at: Some(agents_db::now_ms()),
            messages: vec![agents_acp::TranscriptMessage::text(
                agents_acp::TranscriptRole::User,
                "你好",
            )],
            native_session_id: None,
        }];
        view.import_state
            .agent_names
            .insert("claude-code".to_string(), "Claude Code".to_string());
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-import-row-0").is_some(),
        "扫描结果应渲染成列表行"
    );
    assert!(
        cx.debug_bounds("wb-import-confirm").is_some(),
        "面板底部应有导入按钮"
    );
}

#[gpui_kit::test]
fn primary_header_shows_close_pane_only_when_split_open(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    let clicked = Rc::new(Cell::new(false));
    let flag = Rc::clone(&clicked);
    view.update(cx, |view, _| {
        view.set_split_toggle(Rc::new(move |_, _| flag.set(true)));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-header-split-close").is_none(),
        "单窗格不应出现关闭窗格按钮"
    );
    assert!(
        cx.debug_bounds("wb-header-split").is_none(),
        "顶栏不应再出现独立分屏按钮"
    );

    view.update(cx, |view, cx| {
        view.set_split_open(true);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let close = cx
        .debug_bounds("wb-header-split-close")
        .expect("分屏打开后顶栏应出现关闭窗格按钮");
    cx.simulate_click(close.center(), Modifiers::default());
    assert!(clicked.get(), "点击关闭窗格应触发壳层回调");
}

/// 回归：壳层处理器会更新同一个 `WorkbenchView`（同步分屏选中态）。
/// 按钮的 `on_click` 不能再包一层 `weak.update`，否则嵌套租借会 panic。
#[gpui_kit::test]
fn primary_split_close_handler_can_update_the_same_view(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    let target = view.clone();
    view.update(cx, |view, _| {
        view.set_split_open(true);
        view.set_split_toggle(Rc::new(move |_window, cx| {
            target.update(cx, |view, cx| {
                view.set_split_open(false);
                cx.notify();
            });
        }));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let close = cx
        .debug_bounds("wb-header-split-close")
        .expect("分屏打开后顶栏应出现关闭窗格按钮");
    cx.simulate_click(close.center(), Modifiers::default());
    assert!(
        view.read_with(cx, |view, _| !view.split_open),
        "关闭窗格回调应能更新同一个 WorkbenchView"
    );
}

#[gpui_kit::test]
fn compact_workbench_hides_sidebar_and_closes_split(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, view_cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new_compact(app_state, None, window, cx));
    view_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    let target = view.clone();
    view.update(view_cx, |view, _| {
        view.set_split_close(Rc::new(move |_window, cx| {
            target.update(cx, |view, cx| {
                view.set_split_open(true);
                cx.notify();
            });
        }));
    });
    view_cx.run_until_parked();
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view_cx.debug_bounds("wb-header-split").is_none(),
        "紧凑窗格不应出现分屏开关"
    );
    let close = view_cx
        .debug_bounds("wb-header-split-close")
        .expect("紧凑窗格顶栏应有闭合分屏按钮");
    view_cx.simulate_click(close.center(), Modifiers::default());
    assert!(
        view.read_with(view_cx, |view, _| view.split_open),
        "关闭分屏回调应能更新同一个 WorkbenchView"
    );

    // 紧凑窗格的侧栏体不渲染工作区 / 会话树。
    let (_sidebar, sidebar_cx) =
        cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
    sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        sidebar_cx.debug_bounds("wb-sidebar").is_none(),
        "紧凑窗格不应渲染侧栏"
    );
}

/// 审批卡：危险命令显示风险徽标，路径显示为文件标签，diff 显示增删统计与彩色行。
#[gpui_kit::test]
fn approval_card_shows_risk_badge_chips_and_diff(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "审批测试");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.permission(melody_engine::PermissionView {
        request_id: melody_engine::RpcId::Number(1),
        title: "执行命令".to_string(),
        kind: "execute".to_string(),
        command: Some("sudo rm -rf build".to_string()),
        paths: vec![
            "src/main.rs".to_string(),
            "/Users/me/project/lib/view.rs".to_string(),
        ],
        diffs: vec![melody_engine::ToolDiff {
            path: "src/main.rs".to_string(),
            old: "let a = 1;\nlet b = 2;\n".to_string(),
            new: "let a = 1;\nlet b = 3;\nlet c = 4;\n".to_string(),
        }],
        options: vec![melody_engine::PermissionOptionView {
            option_id: "allow".to_string(),
            name: "允许".to_string(),
            scope: "本次".to_string(),
            allow: true,
        }],
        queue: 1,
    });
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let card = cx.debug_bounds("wb-perm-card").expect("审批卡");
    let risk = cx.debug_bounds("wb-perm-risk").expect("风险徽标");
    let chips = cx.debug_bounds("wb-perm-chips").expect("路径标签");
    let diff = cx.debug_bounds("wb-perm-diff").expect("彩色 diff");
    assert!(card.size.width > px(0.0) && card.size.height > px(0.0));
    assert!(risk.top() >= card.top() && risk.bottom() <= card.bottom());
    assert!(chips.top() >= risk.bottom());
    assert!(diff.top() >= chips.bottom());
    assert!(
        diff.bottom() <= card.bottom(),
        "diff 不应溢出审批卡：{diff:?} / {card:?}"
    );
}

/// 结构化提问卡：一次显示一题、未回答时跨重绘保留，提交后记录回答摘要并
/// 发 RespondQuestion。
#[gpui_kit::test]
fn question_card_renders_steps_and_records_answers(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "提问测试");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
        "type": "object",
        "required": ["q1"],
        "properties": {
            "q1": {
                "type": "string",
                "title": "部署环境",
                "oneOf": [
                    { "const": "staging", "title": "预发" },
                    { "const": "prod", "title": "生产", "description": "线上环境" }
                ]
            }
        }
    }))
    .expect("schema 应解析成功");
    view.update(cx, |view, cx| {
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.chats.insert(session_id.clone(), chat);
        view.apply_engine_events(
            vec![EngineEvent::QuestionRequest {
                session_id: session_id.clone(),
                request_id: RpcId::Number(7),
                title: "部署前确认".to_string(),
                message: "部署前确认".to_string(),
                questions,
                queue: 1,
            }],
            cx,
        );
        // 测试没有真实 store：reload 会清空节点，重新灌回快照。
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let card = cx.debug_bounds("wb-question-card").expect("提问卡");
    let option = cx.debug_bounds("wb-question-option").expect("选项");
    let next = cx.debug_bounds("wb-question-next").expect("下一步按钮");
    let back = cx.debug_bounds("wb-question-back").expect("上一步按钮");
    assert!(card.size.width > px(0.0) && card.size.height > px(0.0));
    assert!(option.top() >= card.top() && option.bottom() <= card.bottom());
    assert!(next.bottom() <= card.bottom() && back.bottom() <= card.bottom());

    // 未回答的提问卡跨重绘保留在会话状态里。
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let pending = view.read_with(cx, |view, _| {
        view.chats
            .get(&session_id)
            .map(|chat| chat.questions.len())
            .unwrap_or(0)
    });
    assert_eq!(pending, 1, "未回答的提问卡应跨重绘保留");

    // 选中第二项后提交：记录摘要并发 RespondQuestion。
    view.update(cx, |view, cx| {
        if let Some(chat) = view.chats.get_mut(&session_id) {
            if let Some(deck) = chat.question_deck_mut() {
                deck.select(1);
            }
        }
        view.submit_question(melody_engine::types::QuestionAction::Accept, cx);
    });
    let (pending, notices, command) = view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话状态");
        let notices = chat
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let command = view
            .sent_commands
            .iter()
            .rev()
            .find_map(|command| match command {
                EngineCmd::RespondQuestion {
                    request_id,
                    action,
                    answers,
                    ..
                } => Some((request_id.clone(), *action, answers.clone())),
                _ => None,
            });
        (chat.questions.len(), notices, command)
    });
    assert_eq!(pending, 0, "提交后移出待答队列");
    assert!(
        notices.iter().any(|text| text.contains("已提交提问")),
        "聊天流里应记录回答摘要：{notices:?}"
    );
    let (request_id, action, answers) = command.expect("应下发 RespondQuestion");
    assert_eq!(request_id, RpcId::Number(7));
    assert_eq!(action, melody_engine::types::QuestionAction::Accept);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].choices, vec![1]);
}

/// 两个并发会话拿到同一个 Agent 请求 id：提问输入框与草稿必须按会话隔离，
/// 清掉一个请求的输入框不影响另一个会话的同 id 请求。
#[gpui_kit::test]
fn question_inputs_are_scoped_by_session_for_same_request_id(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session_a = Session::new(&workspace.id, "workbench", "会话 A");
    let session_b = Session::new(&workspace.id, "workbench", "会话 B");
    let workspace_id = workspace.id.clone();
    let id_a = session_a.id.clone();
    let id_b = session_b.id.clone();
    let questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
        "type": "object",
        "properties": {
            "note": { "type": "string", "title": "备注" }
        }
    }))
    .expect("schema 应解析成功");
    let make_chat = || {
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.question(super::question_card::QuestionCard {
            request_id: RpcId::Number(7),
            title: "同一请求 id".to_string(),
            message: "同一请求 id".to_string(),
            questions: questions.clone(),
        });
        chat
    };
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session_a, session_b],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(id_a.clone());
        view.chats.insert(id_a.clone(), make_chat());
        view.chats.insert(id_b.clone(), make_chat());
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    // 切到会话 B 再渲染一次：两个会话各自创建自己的输入框。
    view.update(cx, |view, _| {
        view.active_session = Some(id_b.clone());
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let key_a = (id_a.clone(), RpcId::Number(7), 0);
    let key_b = (id_b.clone(), RpcId::Number(7), 0);
    let (entity_a, entity_b) = view.read_with(cx, |view, _| {
        assert_eq!(view.question_inputs.len(), 2, "两个会话各有一个输入框");
        let a = view
            .question_inputs
            .get(&key_a)
            .expect("会话 A 输入框")
            .clone();
        let b = view
            .question_inputs
            .get(&key_b)
            .expect("会话 B 输入框")
            .clone();
        assert_ne!(a.entity_id(), b.entity_id(), "同请求 id 不得共用输入框实体");
        (a, b)
    });

    // 在会话 A 的输入框里输入文本（set_value 本身不发 Change，这里手动
    // 触发它绑定的 Change 回调）：只更新会话 A 的草稿，不串到会话 B。
    cx.update(|window, cx| {
        entity_a.update(cx, |state, cx| {
            state.set_value("A 的备注".to_string(), window, cx);
        });
    });
    view.update(cx, |view, cx| {
        view.on_question_input_event(
            key_a.clone(),
            &gpui_kit::component::input::InputEvent::Change,
            cx,
        );
    });
    let (text_a, text_b) = view.read_with(cx, |view, _| {
        let read = |id: &str| {
            view.chats
                .get(id)
                .and_then(|chat| chat.question_deck())
                .and_then(|deck| deck.draft())
                .map(|draft| draft.text.clone())
                .unwrap_or_default()
        };
        (read(&id_a), read(&id_b))
    });
    assert_eq!(text_a, "A 的备注");
    assert_eq!(text_b, "", "会话 B 的草稿不得被串写");

    // 会话 B 输入自己的文本：两边互不影响。
    cx.update(|window, cx| {
        entity_b.update(cx, |state, cx| {
            state.set_value("B 的备注".to_string(), window, cx);
        });
    });
    view.update(cx, |view, cx| {
        view.on_question_input_event(
            key_b.clone(),
            &gpui_kit::component::input::InputEvent::Change,
            cx,
        );
    });
    let (text_a, text_b) = view.read_with(cx, |view, _| {
        let read = |id: &str| {
            view.chats
                .get(id)
                .and_then(|chat| chat.question_deck())
                .and_then(|deck| deck.draft())
                .map(|draft| draft.text.clone())
                .unwrap_or_default()
        };
        (read(&id_a), read(&id_b))
    });
    assert_eq!(text_a, "A 的备注");
    assert_eq!(text_b, "B 的备注");

    // 只清会话 A 的输入框：会话 B 的同 id 输入框仍保留。
    view.update(cx, |view, _| {
        view.drop_question_inputs(&id_a, &RpcId::Number(7));
    });
    view.read_with(cx, |view, _| {
        assert!(!view.question_inputs.contains_key(&key_a));
        assert!(view.question_inputs.contains_key(&key_b));
    });
}

/// 提问输入框聚焦时：普通按键照常输入，只有 Cmd/Ctrl+Enter（前进 / 提交）
/// 与纯 Esc（取消）交给提问卡；Cmd/Ctrl+←/→/1 等组合键交还输入框，
/// 不得切题、回退或选中选项；Composer 聚焦时纯 Esc 归 Composer，不取消提问卡。
#[gpui_kit::test]
fn question_input_lets_modified_keys_through_and_submits_with_secondary_enter(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    cx.update(|window, _| window.activate_window());

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("tst", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "键盘测试");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
        "type": "object",
        "required": ["env"],
        "properties": {
            "env": {
                "type": "string",
                "title": "部署环境",
                "oneOf": [
                    { "const": "staging", "title": "预发" },
                    { "const": "prod", "title": "生产" },
                    { "const": "other", "title": "其他" }
                ]
            },
            "env_other": { "type": "string", "title": "其他环境" },
            "note": { "type": "string", "title": "备注" }
        }
    }))
    .expect("schema 应解析成功");
    assert_eq!(questions.len(), 2);
    view.update(cx, |view, cx| {
        let mut chat = ChatState::new();
        chat.loaded = true;
        view.chats.insert(session_id.clone(), chat);
        view.apply_engine_events(
            vec![EngineEvent::QuestionRequest {
                session_id: session_id.clone(),
                request_id: RpcId::Number(9),
                title: "部署前确认".to_string(),
                message: "部署前确认".to_string(),
                questions,
                queue: 1,
            }],
            cx,
        );
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();

    let focus_question_input = |cx: &mut VisualTestContext| {
        let input = cx.debug_bounds("wb-question-input").expect("提问输入框");
        cx.simulate_click(input.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
    };
    let focus_composer = |cx: &mut VisualTestContext| {
        let focus = view.read_with(cx, |view, cx| {
            view.composer_state(cx).read(cx).focus_handle(cx)
        });
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
    };
    let deck_state = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| {
            let deck = view
                .chats
                .get(&session_id)
                .and_then(|chat| chat.question_deck())
                .expect("提问卡");
            (
                deck.step,
                deck.draft()
                    .map(|draft| draft.selected.clone())
                    .unwrap_or_default(),
                deck.draft()
                    .map(|draft| draft.text.clone())
                    .unwrap_or_default(),
            )
        })
    };
    let input_value = |cx: &mut VisualTestContext, step: usize, request: i64| {
        view.read_with(cx, |view, cx| {
            view.question_inputs
                .get(&(session_id.clone(), RpcId::Number(request), step))
                .expect("提问输入框")
                .read(cx)
                .value()
        })
    };

    // 焦点进入第 0 题的「其他」输入框。
    focus_question_input(cx);
    view.read_with(cx, |view, _| {
        assert!(view.question_input_focused, "输入框应获得焦点");
        assert!(!view.composer_focused);
    });

    // Cmd/Ctrl+1 不得选中选项。
    cx.simulate_keystrokes("secondary-1");
    cx.run_until_parked();
    assert!(deck_state(cx).1.is_empty(), "Cmd/Ctrl+1 不应选中选项");

    // 普通输入正常进入输入框，并同步到当前题草稿。
    cx.simulate_input("staging");
    cx.run_until_parked();
    assert_eq!(input_value(cx, 0, 9), "staging");
    let (step, selected, text) = deck_state(cx);
    assert_eq!(step, 0, "纯文本输入不应切题");
    assert!(selected.is_empty(), "纯文本回答不得顺带勾选选项");
    assert_eq!(text, "staging");

    // 已答必答题后 Cmd/Ctrl+→ 仍不得切题。
    cx.simulate_keystrokes("secondary-right");
    cx.run_until_parked();
    assert_eq!(deck_state(cx).0, 0, "Cmd/Ctrl+→ 不应切换问题");

    // 纯 Enter 交给输入框：同步文本后前进到下一题（非最后一题）。
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(deck_state(cx).0, 1, "输入框 Enter 应前进到第 2 题");
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // 第 1 题（备注自由文本）：Cmd/Ctrl+← 不得回到上一题。
    focus_question_input(cx);
    cx.simulate_keystrokes("secondary-left");
    cx.run_until_parked();
    assert_eq!(deck_state(cx).0, 1, "Cmd/Ctrl+← 不应回退问题");

    cx.simulate_input("done");
    cx.run_until_parked();
    assert_eq!(input_value(cx, 1, 9), "done");
    assert_eq!(deck_state(cx).2, "done");

    // Cmd/Ctrl+Enter 在最后一题提交整张表单。
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    let (pending, notices, command) = view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话状态");
        let notices = chat
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let command = view
            .sent_commands
            .iter()
            .rev()
            .find_map(|command| match command {
                EngineCmd::RespondQuestion {
                    request_id,
                    action,
                    answers,
                    ..
                } => Some((request_id.clone(), *action, answers.clone())),
                _ => None,
            });
        (chat.questions.len(), notices, command)
    });
    assert_eq!(pending, 0, "Cmd/Ctrl+Enter 提交后应移出待答队列");
    assert!(
        notices.iter().any(|text| text.contains("已提交提问")),
        "应记录回答摘要：{notices:?}"
    );
    let (request_id, action, answers) = command.expect("应下发 RespondQuestion");
    assert_eq!(request_id, RpcId::Number(9));
    assert_eq!(action, melody_engine::types::QuestionAction::Accept);
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0].text, "staging");
    assert_eq!(answers[1].text, "done");

    // 纯 Esc 在输入框聚焦时按提问卡语义取消。
    let cancel_questions = agents_acp::protocol::parse_question_form(&serde_json::json!({
        "type": "object",
        "properties": {
            "reason": { "type": "string", "title": "原因" }
        }
    }))
    .expect("schema 应解析成功");
    view.update(cx, |view, cx| {
        if let Some(chat) = view.chats.get_mut(&session_id) {
            chat.question(super::question_card::QuestionCard {
                request_id: RpcId::Number(10),
                title: "取消确认".to_string(),
                message: "取消确认".to_string(),
                questions: cancel_questions,
            });
        }
        view.question_focus_pending = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // Composer 聚焦时纯 Esc 属于 Composer（关浮层 / 清引用 / 取消长按），
    // 不得取消待答提问卡。
    focus_composer(cx);
    view.read_with(cx, |view, _| {
        assert!(view.composer_focused, "Composer 应获得焦点");
        assert!(!view.question_input_focused, "提问输入框应已失焦");
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话状态");
        assert_eq!(
            chat.questions.len(),
            1,
            "Composer 聚焦时 Esc 不应取消待答提问卡"
        );
        assert!(
            !view.sent_commands.iter().any(|command| matches!(
                command,
                EngineCmd::RespondQuestion { request_id, .. }
                    if request_id == &RpcId::Number(10)
            )),
            "Composer 聚焦时 Esc 不应下发提问答复"
        );
    });

    // 焦点回到提问输入框后，纯 Esc 才按提问卡语义取消。
    focus_question_input(cx);
    view.read_with(cx, |view, _| {
        assert!(view.question_input_focused, "提问输入框应获得焦点");
        assert!(!view.composer_focused);
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let (pending, notices, command) = view.read_with(cx, |view, _| {
        let chat = view.chats.get(&session_id).expect("会话状态");
        let notices = chat
            .blocks
            .iter()
            .filter_map(|block| match block {
                Block::Notice { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let command = view
            .sent_commands
            .iter()
            .rev()
            .find_map(|command| match command {
                EngineCmd::RespondQuestion {
                    request_id,
                    action,
                    answers,
                    ..
                } if request_id == &RpcId::Number(10) => Some((*action, answers.clone())),
                _ => None,
            });
        (chat.questions.len(), notices, command)
    });
    assert_eq!(pending, 0, "Esc 应取消并移出提问卡");
    assert!(
        notices.iter().any(|text| text.contains("已取消提问")),
        "应记录取消摘要：{notices:?}"
    );
    let (action, answers) = command.expect("应下发取消答复");
    assert_eq!(action, melody_engine::types::QuestionAction::Cancel);
    assert!(answers.is_empty());
}

/// 建一个带真实内存库（`WorkbenchStore::open_in_memory`）的工作台视图：
/// 不拉引擎子进程，但重命名 / 删除都真正落到仓储层。
fn memory_store_view_with_titles<'a>(
    cx: &'a mut TestAppContext,
    workspace_root: &str,
    titles: &[&str],
) -> (
    Entity<WorkbenchView>,
    &'a mut VisualTestContext,
    Vec<String>,
    tempfile::TempDir,
) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, view_cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    view_cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let store = WorkbenchStore::open_in_memory().expect("内存库");
    let workspace = store
        .add_workspace(Path::new(workspace_root))
        .expect("工作区");
    let mut session_ids = Vec::with_capacity(titles.len());
    for title in titles {
        let session = store.create_session(&workspace.id).expect("会话");
        if *title != "新会话" {
            store.rename_session(&session.id, title).expect("写入标题");
        }
        session_ids.push(session.id);
    }
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.store = Some(store);
            view.reload(cx);
        });
    });
    (view, view_cx, session_ids, dir)
}

fn leak_selector(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

fn memory_store_view<'a>(
    cx: &'a mut TestAppContext,
    workspace_root: &str,
    title: &str,
) -> (
    Entity<WorkbenchView>,
    &'a mut VisualTestContext,
    String,
    tempfile::TempDir,
) {
    let (view, view_cx, mut ids, dir) = memory_store_view_with_titles(cx, workspace_root, &[title]);
    (view, view_cx, ids.remove(0), dir)
}

/// 行内重命名必须经 `WorkbenchStore::rename_session` 持久化，空白标题不覆盖。
#[gpui_kit::test]
fn session_rename_persists_in_store_and_ignores_blank(cx: &mut TestAppContext) {
    let (view, view_cx, session_id, _dir) =
        memory_store_view(cx, "/tmp/melody-m37-rename", "旧标题");
    view_cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_rename(&session_id, "旧标题", window, cx);
            view.rename_input.update(cx, |input, cx| {
                input.set_value("修复登录崩溃", window, cx);
            });
            view.commit_rename(cx);
        });
    });
    assert_eq!(
        view.read_with(view_cx, |view, _| {
            view.session_by_id(&session_id)
                .map(|session| session.title.clone())
        }),
        Some("修复登录崩溃".to_string()),
        "重命名后侧栏快照应更新"
    );
    assert_eq!(
        view.read_with(view_cx, |view, _| {
            view.store
                .as_ref()
                .and_then(|store| store.get_session(&session_id).ok().flatten())
                .map(|session| session.title)
        }),
        Some("修复登录崩溃".to_string()),
        "重命名必须持久化到 WorkbenchStore"
    );

    // 空白标题等于取消：不能把已有标题清空。
    view_cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_rename(&session_id, "修复登录崩溃", window, cx);
            view.rename_input
                .update(cx, |input, cx| input.set_value("   ", window, cx));
            view.commit_rename(cx);
        });
    });
    assert_eq!(
        view.read_with(view_cx, |view, _| {
            view.store
                .as_ref()
                .and_then(|store| store.get_session(&session_id).ok().flatten())
                .map(|session| session.title)
        }),
        Some("修复登录崩溃".to_string()),
        "空白标题不得覆盖已有标题"
    );
}

/// 删除先隐藏行并出现撤销条；点「撤销」恢复会话且不删库。
#[gpui_kit::test]
fn delete_session_can_be_undone_before_window_expires(cx: &mut TestAppContext) {
    let (view, view_cx, session_id, _dir) =
        memory_store_view(cx, "/tmp/melody-m37-undo", "待删除会话");
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| view.delete_session(&session_id, cx));
    });
    assert!(
        view.read_with(view_cx, |view, _| view
            .pending_deletes
            .contains_key(&session_id)),
        "删除应先进入撤销窗口"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .store
            .as_ref()
            .and_then(|store| store.get_session(&session_id).ok().flatten())
            .is_some()),
        "撤销窗口内会话应仍在库里"
    );

    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let undo = view_cx
        .debug_bounds("wb-undo-delete-action")
        .expect("删除后应出现撤销按钮");
    view_cx.simulate_click(undo.center(), Modifiers::default());

    assert!(
        view.read_with(view_cx, |view, _| view.pending_deletes.is_empty()),
        "撤销后待删集合应清空"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .returning_sessions
            .contains_key(&session_id)),
        "撤销恢复的会话应标记返回动画代次"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .any(|session| session.id == session_id)),
        "撤销后侧栏应恢复该会话"
    );
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view_cx.debug_bounds("wb-undo-delete").is_none(),
        "撤销后提示条应消失"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .store
            .as_ref()
            .and_then(|store| store.get_session(&session_id).ok().flatten())
            .is_some()),
        "撤销后会话必须仍在库里"
    );
}

/// 撤销窗口到期后，定时器把会话真正删库并清掉提示条。
#[gpui_kit::test]
fn delete_session_persists_after_undo_window_expires(cx: &mut TestAppContext) {
    let (view, view_cx, session_id, _dir) =
        memory_store_view(cx, "/tmp/melody-m37-expire", "到期删除");
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| view.delete_session(&session_id, cx));
    });
    assert!(
        view.read_with(view_cx, |view, _| view
            .pending_deletes
            .contains_key(&session_id)),
        "删除应先进入撤销窗口"
    );

    view_cx
        .executor()
        .advance_clock(DELETE_UNDO_WINDOW + std::time::Duration::from_millis(50));
    view_cx.run_until_parked();

    assert!(
        view.read_with(view_cx, |view, _| view.pending_deletes.is_empty()),
        "窗口到期后待删集合应清空"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .store
            .as_ref()
            .and_then(|store| store.get_session(&session_id).ok().flatten())
            .is_none()),
        "窗口到期后会话应真正删库"
    );
    assert!(
        view.read_with(view_cx, |view, _| !view
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .any(|session| session.id == session_id)),
        "到期后侧栏快照不再包含该会话"
    );
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view_cx.debug_bounds("wb-undo-delete").is_none(),
        "到期后提示条应消失"
    );
}

/// 删除当前会话后：待删会话不得进入首页「继续会话」Pickup，也不可被选中。
#[gpui_kit::test]
fn delete_active_session_is_hidden_from_pickup_and_not_selectable(cx: &mut TestAppContext) {
    let (view, view_cx, ids, _dir) =
        memory_store_view_with_titles(cx, "/tmp/melody-m37-pickup", &["待删会话", "保留会话"]);
    let (doomed, kept) = (ids[0].clone(), ids[1].clone());
    let workspace_id = view.read_with(view_cx, |view, _| view.nodes[0].workspace.id.clone());
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.chats.entry(doomed.clone()).or_default().loaded = true;
            view.active_workspace = Some(workspace_id.clone());
            view.active_session = Some(doomed.clone());
            cx.notify();
        });
    });
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| view.delete_session(&doomed, cx));
    });
    assert!(view.read_with(view_cx, |view, _| view
        .pending_deletes
        .contains_key(&doomed)));

    // collect 过滤掉待删会话，其它会话仍在。
    let pickup = view.read_with(view_cx, |view, _| {
        home_pickup::collect(
            &view.nodes,
            view.active_session.as_deref(),
            &view.statuses,
            |id| view.pending_deletes.contains_key(id),
        )
    });
    assert!(
        pickup.iter().all(|entry| entry.session_id != doomed),
        "待删会话不得进入 Pickup"
    );
    assert!(
        pickup.iter().any(|entry| entry.session_id == kept),
        "未删除的会话仍应在 Pickup 里"
    );

    // 首页实际渲染：只剩保留会话一行。
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view_cx.debug_bounds("wb-pickup").is_some(),
        "保留会话应渲染 Pickup"
    );
    assert!(
        view_cx.debug_bounds("wb-pickup-row-1").is_none(),
        "待删会话不得占 Pickup 行"
    );

    // 待删会话不可选中，活会话查询也不可见。
    let active_before = view.read_with(view_cx, |view, _| view.active_session.clone());
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.select_session(&workspace_id, &doomed, cx)
        });
    });
    assert_eq!(
        view.read_with(view_cx, |view, _| view.active_session.clone()),
        active_before,
        "select_session 不得切进待删会话"
    );
    assert!(
        view.read_with(view_cx, |view, _| view.session_by_id(&doomed).is_none()),
        "待删会话对活会话查询不可见"
    );
}

/// 连续删除共用一条撤销提示，点「撤销」一次恢复全部待删会话。
#[gpui_kit::test]
fn multi_delete_uses_one_undo_banner_and_restores_all(cx: &mut TestAppContext) {
    let (view, view_cx, ids, _dir) =
        memory_store_view_with_titles(cx, "/tmp/melody-m37-multi", &["会话甲", "会话乙"]);
    let (first, second) = (ids[0].clone(), ids[1].clone());
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.delete_session(&first, cx);
            view.delete_session(&second, cx);
        });
    });
    assert_eq!(
        view.read_with(view_cx, |view, _| view.pending_deletes.len()),
        2,
        "两条删除都应在撤销窗口内"
    );
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let undo = view_cx
        .debug_bounds("wb-undo-delete-action")
        .expect("多条删除共用一条撤销提示条");
    view_cx.simulate_click(undo.center(), Modifiers::default());
    assert!(
        view.read_with(view_cx, |view, _| view.pending_deletes.is_empty()),
        "点一次撤销应恢复全部待删会话"
    );
    for id in [first, second] {
        assert!(
            view.read_with(view_cx, |view, _| view
                .nodes
                .iter()
                .flat_map(|node| node.sessions.iter())
                .any(|session| session.id == id)),
            "撤销后侧栏应恢复 {id}"
        );
        assert!(
            view.read_with(view_cx, |view, _| view
                .store
                .as_ref()
                .and_then(|store| store.get_session(&id).ok().flatten())
                .is_some()),
            "撤销后库里应保留 {id}"
        );
    }
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view_cx.debug_bounds("wb-undo-delete").is_none(),
        "撤销后提示条应消失"
    );
}

/// 置顶落库并在同工作区内排最前；侧栏渲染置顶标记，刷新后仍保持。
#[gpui_kit::test]
fn pin_persists_sorts_first_and_renders_marker(cx: &mut TestAppContext) {
    let (view, target, before_first, _dir) = {
        let (view, view_cx, ids, dir) =
            memory_store_view_with_titles(cx, "/tmp/melody-m59-pin", &["会话甲", "会话乙"]);
        let before_first = view.read_with(view_cx, |view, _| view.nodes[0].sessions[0].id.clone());
        let target = ids
            .iter()
            .find(|id| **id != before_first)
            .cloned()
            .expect("应有未置顶的目标会话");

        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| view.toggle_session_pin(&target, cx));
        });
        assert!(
            view.read_with(view_cx, |view, _| view.pinned_sessions.contains(&target)),
            "置顶后快照应记录置顶 id"
        );
        assert_eq!(
            view.read_with(view_cx, |view, _| view.nodes[0].sessions[0].id.clone()),
            target,
            "置顶会话必须排在同工作区最前"
        );
        let activity = view.read_with(view_cx, |view, _| {
            view.store
                .as_ref()
                .and_then(|store| store.session_activity(&target).ok().flatten())
        });
        assert!(
            activity.and_then(|entry| entry.pinned_at).is_some(),
            "置顶必须持久化到数据库"
        );

        // 重读快照后仍保持置顶顺序。
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| view.reload(cx));
        });
        assert_eq!(
            view.read_with(view_cx, |view, _| view.nodes[0].sessions[0].id.clone()),
            target
        );
        (view, target, before_first, dir)
    };

    let (_sidebar, sidebar_cx) =
        cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
    sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        sidebar_cx
            .debug_bounds(leak_selector(format!("wb-session-pin-{target}")))
            .is_some(),
        "置顶行应渲染小标记"
    );

    // 取消置顶：持久化清除并恢复最近活动排序。
    sidebar_cx.update(|_, cx| {
        view.update(cx, |view, cx| view.toggle_session_pin(&target, cx));
    });
    let pinned = sidebar_cx.update(|_, cx| view.read(cx).pinned_sessions.contains(&target));
    assert!(!pinned, "取消置顶后快照应移除置顶 id");
    let activity = sidebar_cx.update(|_, cx| {
        view.read(cx)
            .store
            .as_ref()
            .and_then(|store| store.session_activity(&target).ok().flatten())
    });
    assert_eq!(activity.and_then(|entry| entry.pinned_at), None);
    let first = sidebar_cx.update(|_, cx| view.read(cx).nodes[0].sessions[0].id.clone());
    assert_eq!(first, before_first, "取消置顶后回到原来的最近活动排序");
}

/// 归档立即移出活动树并写库，出现归档撤销条；点「撤销」清回 NULL 并恢复会话。
#[gpui_kit::test]
fn archive_hides_row_and_undo_restores(cx: &mut TestAppContext) {
    let (view, view_cx, ids, _dir) = memory_store_view_with_titles(
        cx,
        "/tmp/melody-m59-archive-undo",
        &["要归档的会话", "保留会话"],
    );
    let archived = ids[0].clone();
    let workspace_id = view.read_with(view_cx, |view, _| view.nodes[0].workspace.id.clone());
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.chats.entry(archived.clone()).or_default().loaded = true;
            view.active_workspace = Some(workspace_id.clone());
            view.active_session = Some(archived.clone());
            view.archive_session(&archived, cx);
        });
    });

    assert!(view.read_with(view_cx, |view, _| view
        .pending_archives
        .contains_key(&archived)));
    assert_ne!(
        view.read_with(view_cx, |view, _| view.active_session.clone()),
        Some(archived.clone()),
        "归档当前会话后不能继续选中它"
    );
    let activity = view.read_with(view_cx, |view, _| {
        view.store
            .as_ref()
            .and_then(|store| store.session_activity(&archived).ok().flatten())
    });
    assert!(
        activity.and_then(|entry| entry.archived_at).is_some(),
        "归档应立即写入 archived_at"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .all(|session| session.id != archived)),
        "归档会话必须从活动树移除"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .archived_sessions
            .iter()
            .any(|entry| entry.session.id == archived)),
        "已归档列表应包含该会话"
    );

    // 归档会话不可选中。
    let active_before = view.read_with(view_cx, |view, _| view.active_session.clone());
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.select_session(&workspace_id, &archived, cx)
        });
    });
    assert_eq!(
        view.read_with(view_cx, |view, _| view.active_session.clone()),
        active_before,
        "归档会话不得被选中"
    );

    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let undo = view_cx
        .debug_bounds("wb-undo-archive-action")
        .expect("归档后应出现撤销按钮");
    view_cx.simulate_click(undo.center(), Modifiers::default());

    assert!(
        view.read_with(view_cx, |view, _| view.pending_archives.is_empty()),
        "撤销后归档窗口应清空"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .returning_sessions
            .contains_key(&archived)),
        "撤销恢复的会话应标记返回动画代次"
    );
    let activity = view.read_with(view_cx, |view, _| {
        view.store
            .as_ref()
            .and_then(|store| store.session_activity(&archived).ok().flatten())
    });
    assert_eq!(
        activity.and_then(|entry| entry.archived_at),
        None,
        "撤销恢复必须清空 archived_at"
    );
    assert!(
        view.read_with(view_cx, |view, _| view
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .any(|session| session.id == archived)),
        "撤销后会话应回到活动树"
    );
    assert!(view.read_with(view_cx, |view, _| view.archived_sessions.is_empty()));
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view_cx.debug_bounds("wb-undo-archive").is_none(),
        "撤销后归档提示条应消失"
    );
}

/// 归档撤销窗口到期：只收起提示条，归档状态保留在库里与已归档列表。
#[gpui_kit::test]
fn archive_expiry_keeps_session_archived(cx: &mut TestAppContext) {
    let (view, view_cx, session_id, _dir) =
        memory_store_view(cx, "/tmp/melody-m59-archive-expire", "到期归档");
    view_cx.update(|_, cx| {
        view.update(cx, |view, cx| view.archive_session(&session_id, cx));
    });
    assert!(view.read_with(view_cx, |view, _| view
        .pending_archives
        .contains_key(&session_id)));

    view_cx
        .executor()
        .advance_clock(ARCHIVE_UNDO_WINDOW + std::time::Duration::from_millis(50));
    view_cx.run_until_parked();

    assert!(
        view.read_with(view_cx, |view, _| view.pending_archives.is_empty()),
        "窗口到期后归档提示应清空"
    );
    let activity = view.read_with(view_cx, |view, _| {
        view.store
            .as_ref()
            .and_then(|store| store.session_activity(&session_id).ok().flatten())
    });
    assert!(
        activity.and_then(|entry| entry.archived_at).is_some(),
        "窗口到期必须保留归档状态"
    );
    assert!(view.read_with(view_cx, |view, _| view
        .archived_sessions
        .iter()
        .any(|entry| entry.session.id == session_id)));
    assert!(
        view.read_with(view_cx, |view, _| view
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .all(|session| session.id != session_id)),
        "到期后会话仍在活动树之外"
    );
    view_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view_cx.debug_bounds("wb-undo-archive").is_none(),
        "到期后归档提示条应消失"
    );
}

/// 侧栏「已归档」区默认收起、显示真实数量；展开后归档行不可选中，「恢复」带
/// 会话回到活动树并清空归档时间戳。
#[gpui_kit::test]
fn archived_section_lists_and_restores_sessions(cx: &mut TestAppContext) {
    let (view, archived, kept, _dir) = {
        let (view, view_cx, ids, dir) = memory_store_view_with_titles(
            cx,
            "/tmp/melody-m59-archived-list",
            &["已归档会话", "活动会话"],
        );
        let archived = ids[0].clone();
        let kept = ids[1].clone();
        view_cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.archive_session(&archived, cx);
                view.dismiss_all_archives(cx);
            });
        });
        assert_eq!(
            view.read_with(view_cx, |view, _| view.archived_sessions.len()),
            1
        );
        (view, archived, kept, dir)
    };

    let (_sidebar, sidebar_cx) =
        cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
    sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        sidebar_cx.debug_bounds("wb-archived-section").is_some(),
        "侧栏应渲染已归档入口"
    );
    assert!(
        sidebar_cx.debug_bounds("wb-archived-count").is_some(),
        "已归档入口应显示真实数量"
    );
    assert!(
        sidebar_cx.debug_bounds("wb-archived-body").is_none(),
        "已归档区默认收起"
    );

    let toggle = sidebar_cx
        .debug_bounds("wb-archived-toggle")
        .expect("已归档折叠按钮");
    sidebar_cx.simulate_click(toggle.center(), Modifiers::default());
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        sidebar_cx.debug_bounds("wb-archived-body").is_some(),
        "展开后应显示已归档列表"
    );
    let row = sidebar_cx
        .debug_bounds(leak_selector(format!("wb-archived-row-{archived}")))
        .expect("已归档行应渲染");
    let restore = sidebar_cx
        .debug_bounds(leak_selector(format!("wb-archived-restore-{archived}")))
        .expect("已归档行应有恢复按钮");

    // 点已归档行本身不可选中会话。
    let active_before = sidebar_cx.update(|_, cx| view.read(cx).active_session.clone());
    sidebar_cx.simulate_click(
        point(row.left() + px(24.), row.center().y),
        Modifiers::default(),
    );
    let active_after = sidebar_cx.update(|_, cx| view.read(cx).active_session.clone());
    assert_eq!(active_after, active_before, "已归档行不可选中");

    sidebar_cx.simulate_click(restore.center(), Modifiers::default());
    let archived_empty = sidebar_cx.update(|_, cx| view.read(cx).archived_sessions.is_empty());
    assert!(archived_empty, "恢复后已归档列表应清空");
    let in_active_tree = sidebar_cx.update(|_, cx| {
        view.read(cx)
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .any(|session| session.id == archived)
    });
    assert!(in_active_tree, "恢复后会话应回到活动树");
    let kept_still_active = sidebar_cx.update(|_, cx| {
        view.read(cx)
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .any(|session| session.id == kept)
    });
    assert!(kept_still_active, "其他活动会话不受影响");
    let activity = sidebar_cx.update(|_, cx| {
        view.read(cx)
            .store
            .as_ref()
            .and_then(|store| store.session_activity(&archived).ok().flatten())
    });
    assert_eq!(
        activity.and_then(|entry| entry.archived_at),
        None,
        "恢复必须清空 archived_at"
    );
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        sidebar_cx.debug_bounds("wb-archived-body").is_some(),
        "恢复后已归档区保持展开并显示空态"
    );
    assert!(
        sidebar_cx
            .debug_bounds(leak_selector(format!("wb-archived-row-{archived}")))
            .is_none(),
        "恢复后归档行应从已归档列表消失"
    );
}

/// 按会话行省略号只应打开菜单，不得通过冒泡触发选中会话。
#[gpui_kit::test]
fn ellipsis_press_does_not_select_session(cx: &mut TestAppContext) {
    let (view, session_id, active_before, _dir) = {
        let (view, view_cx, session_id, dir) =
            memory_store_view(cx, "/tmp/melody-m37-ellipsis", "菜单会话");
        let active_before = view.read_with(view_cx, |view, _| view.active_session.clone());
        (view, session_id, active_before, dir)
    };
    let (_sidebar, sidebar_cx) =
        cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
    sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
    // 行尾工具只在悬停可见时挂载：把该行的 hover 过渡直接置为显示态。
    sidebar_cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let mut tools =
                crate::motion::InterruptibleTransition::new(0.0, crate::motion::DURATION_FAST);
            tools.set_immediate(1.0);
            view.session_tools_hover.insert(session_id.clone(), tools);
            cx.notify();
        });
    });
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let more = sidebar_cx
        .debug_bounds("wb-session-more")
        .expect("悬停态会话行省略号应渲染");
    sidebar_cx.simulate_mouse_down(more.center(), MouseButton::Left, Modifiers::default());
    let active_after = sidebar_cx.update(|_, cx| view.read(cx).active_session.clone());
    assert_eq!(active_after, active_before, "按省略号不得冒泡触发选中会话");
    assert_ne!(active_after.as_deref(), Some(session_id.as_str()));
}

/// 静止态三悬停工具不可见时不得在行尾留点击死区：点行尾归档按钮位置仍应选中该会话行。
#[gpui_kit::test]
fn hidden_hover_tools_do_not_swallow_row_click(cx: &mut TestAppContext) {
    let (view, target, _dir) = {
        let (view, _view_cx, ids, dir) = memory_store_view_with_titles(
            cx,
            "/tmp/melody-hidden-tools",
            &["第一个会话", "第二个会话"],
        );
        (view, ids[0].clone(), dir)
    };
    let (_sidebar, sidebar_cx) =
        cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
    sidebar_cx.simulate_resize(size(px(240.0), px(720.0)));
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        sidebar_cx
            .debug_bounds(leak_selector(format!("wb-session-archive-{target}")))
            .is_none(),
        "静止态不应挂载透明隐藏工具，否则 disabled Button 仍拦截点击"
    );
    let row = sidebar_cx
        .debug_bounds(leak_selector(format!("wb-session-row-{target}")))
        .expect("会话行应渲染");
    // 行尾（悬停时三工具所在的右侧 ~78px）在静止态必须穿透到行并选中会话。
    let right_end = point(row.origin.x + row.size.width - px(20.), row.center().y);
    sidebar_cx.simulate_mouse_down(right_end, MouseButton::Left, Modifiers::default());
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let active_after = sidebar_cx.update(|_, cx| view.read(cx).active_session.clone());
    assert_eq!(
        active_after.as_deref(),
        Some(target.as_str()),
        "静止态隐藏工具不得拦截点击，行尾点击应落到会话行并选中"
    );
}

/// 删除运行中的会话再撤销：运行态归零、旧流式/审批态丢弃，后续发送直接派发。
#[gpui_kit::test]
fn undo_delete_of_running_session_resets_runtime_state(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        // 不存在的 Agent：引擎侧不会真的拉起子进程。
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("queue-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });

    // 第一条消息：草稿落库并进入 Running。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.home_composer.update(cx, |state, cx| {
                state.set_value("第一条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running)
    );
    assert!(
        view.read_with(cx, |view, _| view
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter())
            .any(|session| session.id == session_id)),
        "发送后会话应已落库进侧栏树"
    );

    // 删除运行中的会话 → 撤销。
    view.update(cx, |view, cx| view.delete_session(&session_id, cx));
    assert!(view.read_with(cx, |view, _| view.pending_deletes.contains_key(&session_id)));
    view.update(cx, |view, cx| view.undo_all_deletes(cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Idle),
        "撤销后运行态必须归零，不能永远停在 Running"
    );
    assert!(
        view.read_with(cx, |view, _| !view.chats.contains_key(&session_id)),
        "旧的流式 / 审批态应丢弃，待选中时重载历史"
    );
    assert!(
        view.read_with(cx, |view, _| !view.history_requested.contains(&session_id)),
        "历史加载标记应清掉，下次选中重新请求"
    );

    // 选中恢复的会话再发送：应直接派发，而不是因陈旧 Running 入队。
    view.update(cx, |view, cx| {
        view.select_session(&workspace.id, &session_id, cx)
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("第二条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    assert_eq!(
        view.read_with(cx, |view, _| {
            view.queued
                .get(&session_id)
                .map(|queue| queue.len())
                .unwrap_or(0)
        }),
        0,
        "撤销后发送不得被陈旧 Running 状态卡进队列"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running),
        "发送应直接进入新一轮 Running"
    );
}

/// 右栏新增的产物 / 看板 / 终端分页：真实扫描、快速切换会话、终端列表与展开抽屉。
#[gpui_kit::test]
fn context_panel_artifacts_board_and_terminal_tabs_work(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let root = dir.path().join("ws");
    std::fs::create_dir_all(root.join("src")).expect("工作区目录");
    std::fs::write(root.join("README.md"), "hello").expect("写 README");
    std::fs::write(root.join("src/main.rs"), "fn main() {}").expect("写 main");
    let workspace = Workspace::new("ws", root.to_string_lossy().to_string());
    let workspace_id = workspace.id.clone();
    let mut current = Session::new(&workspace_id, "workbench", "当前会话");
    current.updated_at = 200;
    let current_id = current.id.clone();
    let mut other = Session::new(&workspace_id, "workbench", "另一个会话");
    other.updated_at = 100;
    let other_id = other.id.clone();
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![current, other],
        }];
        view.active_workspace = Some(workspace_id.clone());
        view.active_session = Some(current_id.clone());
        view.open_context_tab(ContextTab::Files, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // 1) 「产物」页：点 `+` 新标签页启动器，选「产物」卡片，等真实扫描结果渲成文件行。
    let add_tab = cx
        .debug_bounds("wb-context-new-tab")
        .expect("应渲染新标签页按钮");
    cx.simulate_click(add_tab.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let artifacts_card = cx
        .debug_bounds("wb-context-pick-artifacts")
        .expect("启动器应渲染产物卡片");
    cx.simulate_click(artifacts_card.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.context_panel.tab
            == ContextTab::Artifacts),
        "点击产物分页应切换当前分页"
    );
    let mut scanned = false;
    for _ in 0..100 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| {
            !view.context_panel.artifacts_loading && !view.context_panel.artifacts.is_empty()
        }) {
            scanned = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(scanned, "产物页应完成真实工作区扫描");
    assert_eq!(
        view.read_with(cx, |view, _| view.context_panel.artifacts.len()),
        2
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let artifact = cx
        .debug_bounds("wb-context-artifact-0")
        .expect("应渲染产物文件行");
    cx.simulate_click(artifact.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.context_panel.tab == ContextTab::Code),
        "点击产物应在代码页打开文件"
    );

    // 2) 「看板」页：列出会话与实时状态，点击快速切换当前会话。
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let add_tab = cx
        .debug_bounds("wb-context-new-tab")
        .expect("应渲染新标签页按钮");
    cx.simulate_click(add_tab.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let board_card = cx
        .debug_bounds("wb-context-pick-board")
        .expect("启动器应渲染看板卡片");
    cx.simulate_click(board_card.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(view.read_with(cx, |view, _| view.context_panel.tab == ContextTab::Board));
    assert!(
        cx.debug_bounds("wb-context-tab-board").is_none(),
        "看板悬浮卡模式不渲染顶部 7-tab 栏"
    );
    assert!(
        cx.debug_bounds("wb-board-project-card").is_some(),
        "看板应渲染顶部项目卡"
    );
    assert!(
        cx.debug_bounds("wb-board-git").is_some(),
        "看板应渲染 Git 卡片"
    );
    assert!(
        cx.debug_bounds("wb-board-terminal").is_some(),
        "看板应渲染终端卡片"
    );
    assert!(
        cx.debug_bounds("wb-board-sessions").is_none(),
        "对齐 Kettu FloatingBoardRail：不再显示第 4 张会话列表卡片"
    );
    let _ = other_id;

    // 3) 「终端」页：列出已有终端，点击行切换激活终端并展开底部抽屉。
    view.update(cx, |view, cx| {
        for (id, title) in [(1usize, "终端 1"), (2, "终端 2")] {
            view.terminals.push(TerminalTab {
                id,
                title: title.to_string(),
                pane: Rc::new(RefCell::new(TerminalPane::new(80, 24))),
                pty: Rc::new(RefCell::new(None)),
                focus: cx.focus_handle(),
                selection: Rc::new(RefCell::new(None)),
                resize_request: Rc::new(RefCell::new(None)),
            });
        }
        view.active_terminal = 0;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    // 从看板悬浮轨切回常规多分页侧栏，验证终端分页仍正常。
    view.update(cx, |view, cx| {
        view.open_context_tab(ContextTab::Files, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let add_tab = cx
        .debug_bounds("wb-context-new-tab")
        .expect("应渲染新标签页按钮");
    cx.simulate_click(add_tab.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let terminal_card = cx
        .debug_bounds("wb-context-pick-terminal")
        .expect("启动器应渲染终端卡片");
    cx.simulate_click(terminal_card.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(view.read_with(cx, |view, _| view.context_panel.tab == ContextTab::Terminal));
    assert!(
        cx.debug_bounds("wb-context-terminal-new").is_some(),
        "终端页应有新建终端入口"
    );
    let second = cx
        .debug_bounds("wb-context-terminal-row-1")
        .expect("终端页应列出已有终端");
    cx.simulate_click(second.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.active_terminal), 1);
    assert!(
        !view.read_with(cx, |view, cx| {
            view.app_state.read(cx).workbench().terminal_open
        }),
        "在侧栏点击终端行应直接在侧栏切换，不自动弹开底部抽屉"
    );
    assert!(
        cx.debug_bounds("wb-context-terminal-surface").is_some(),
        "底部未展开时，侧栏应直接内嵌活跃终端画面"
    );
    // 主动点击「停靠到底部」按钮才展开底部抽屉。
    let dock = cx
        .debug_bounds("wb-context-terminal-toggle")
        .expect("终端页应有停靠到底部切换按钮");
    cx.simulate_click(dock.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, cx| {
            view.app_state.read(cx).workbench().terminal_open
        }),
        "点击停靠按钮应展开底部终端抽屉"
    );
}

/// 删除拥有活动工作流的会话：runner 必须取消，不再卡住后续工作流启动。
#[gpui_kit::test]
fn deleting_session_cancels_owned_workflow_runner(cx: &mut TestAppContext) {
    use melody_core::config::{WorkflowDefinition, WorkflowStepConfig};

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("workflow-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });
    let workflow = WorkflowDefinition {
        id: "delete-flow".to_string(),
        name: "删除取消".to_string(),
        description: "验证删除会话取消工作流".to_string(),
        steps: vec![WorkflowStepConfig {
            id: "a".to_string(),
            name: "第一步".to_string(),
            prompt: "执行 a".to_string(),
            agent_preset: None,
            approval_gate: true,
            parallel_group: None,
        }],
    };
    assert!(
        view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )),
        "工作流应能启动"
    );
    assert!(view
        .read_with(cx, |view, _| view.workflow_run.as_ref().is_some_and(
            |run| run.is_active() && run.session_id() == session_id
        )));

    // 删除拥有该工作流的会话：CloseSession 不补发 TurnFinished/Status，
    // runner 不能停在 Running/AwaitingApproval。
    view.update(cx, |view, cx| view.delete_session(&session_id, cx));
    assert!(
        view.read_with(cx, |view, _| view
            .workflow_run
            .as_ref()
            .is_none_or(|run| !run.is_active())),
        "删除会话必须取消其活动工作流"
    );

    // 撤销恢复后，新工作流应能重新启动（不会被陈旧 is_active 挡住）。
    view.update(cx, |view, cx| view.undo_all_deletes(cx));
    assert!(
        view.update(cx, |view, cx| view.start_workflow_run(
            &workflow,
            &session_id,
            cx
        )),
        "撤销后应能再次启动工作流"
    );
}

#[gpui_kit::test]
fn cmd_f_opens_find_bar_and_steps_matches_without_motion(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let mut config = AppConfig::default();
    config.appearance.reduce_motion = true;
    let app_state =
        cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("find-workspace");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("find", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "查找测试");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.blocks.push(Block::User {
        text: "Apple pie".to_string(),
        message_id: None,
        created_at: None,
    });
    chat.blocks.push(Block::Assistant(AssistantBlock {
        text: "Another apple here".to_string(),
        thinking: String::new(),
        thinking_open: false,
        streaming: false,
        usage: None,
        duration_ms: 0,
        message_id: None,
        created_at: None,
    }));
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    cx.simulate_keystrokes("secondary-f");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.find_open),
        "Cmd/Ctrl+F 应打开查找条"
    );
    assert!(
        cx.debug_bounds("wb-find-bar").is_some(),
        "查找条应显示在 Composer 上方"
    );

    cx.simulate_input("apple");
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let view = view.read(cx);
            (
                view.find_results.total(),
                view.find_cursor,
                view.find_results.query.clone(),
            )
        })
    };
    assert_eq!(state(cx), (2, Some(0), "apple".to_string()));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-find-marker-1").is_some(),
        "命中的助手块应保留 Markdown 并显示查找标记"
    );
    assert!(
        cx.debug_bounds("wb-find-marker-0").is_none(),
        "用户块用行内高亮，不显示助手块标记"
    );
    // Enter 前进到第二个命中，再 Enter 回绕到第一个。
    cx.simulate_keystrokes("enter");
    assert_eq!(state(cx).1, Some(1));
    cx.simulate_keystrokes("enter");
    assert_eq!(state(cx).1, Some(0));
    // Shift+Enter 反向回绕，Cmd/Ctrl+G 双向步进。
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(state(cx).1, Some(1));
    cx.simulate_keystrokes("secondary-g");
    assert_eq!(state(cx).1, Some(0));
    cx.simulate_keystrokes("secondary-shift-g");
    assert_eq!(state(cx).1, Some(1));

    // Esc 关闭并清空查询与命中；reduce_motion 下立即卸载。
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(!view.read_with(cx, |view, _| view.find_open));
    assert_eq!(state(cx), (0, None, String::new()));
    assert!(
        cx.debug_bounds("wb-find-bar").is_none(),
        "关闭后查找条应卸载"
    );
    assert!(
        cx.debug_bounds("wb-find-marker-1").is_none(),
        "关闭后助手块查找标记一并移除"
    );
}

/// 构造一个静态会话（blocked store，不碰数据库与引擎），供交互 UI 测试使用。
fn static_session_view<'a>(
    cx: &'a mut TestAppContext,
    dir: &tempfile::TempDir,
    title: &str,
    chat: ChatState,
) -> (Entity<WorkbenchView>, &'a mut VisualTestContext, String) {
    cx.update(gpui_kit::init);
    let mut config = AppConfig::default();
    config.appearance.reduce_motion = true;
    let app_state =
        cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    let workspace_root = dir.path().join("interaction-workspace");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("interaction", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", title);
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    (view, cx, session_id)
}

/// 点开顶栏「会话操作」溢出菜单并重绘一帧，供测试断言收进菜单的动作。
fn open_session_menu(cx: &mut VisualTestContext) {
    let menu = cx
        .debug_bounds("wb-header-session-menu")
        .expect("顶栏应有会话操作菜单按钮");
    cx.simulate_click(menu.center(), Modifiers::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
}

#[gpui_kit::test]
fn jump_to_latest_floats_when_scrolled_away_and_returns_to_bottom(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut chat = ChatState::new();
    for index in 0..40 {
        chat.blocks.push(Block::User {
            text: format!("第 {index} 条消息"),
            message_id: None,
            created_at: None,
        });
    }
    chat.loaded = true;
    let (view, cx, session_id) = static_session_view(cx, &dir, "跳转测试", chat);
    let transcript = cx.debug_bounds("wb-transcript").expect("wb-transcript");
    assert!(
        cx.debug_bounds("wb-jump-latest").is_none(),
        "贴底时不显示跳到最新"
    );

    cx.simulate_event(ScrollEvent {
        position: point(transcript.center().x, transcript.center().y),
        delta: ScrollDelta::Pixels(point(px(0.0), px(240.0))),
        modifiers: Default::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let jump = cx
        .debug_bounds("wb-jump-latest")
        .expect("滚离底部后应显示跳到最新按钮");
    assert!(
        !view.read_with(cx, |view, _| view.chats[&session_id].stick),
        "向上滚动应暂停贴底"
    );

    view.update(cx, |view, cx| {
        view.chats
            .get_mut(&session_id)
            .expect("会话")
            .delta(false, "滚走后的新消息");
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.chats[&session_id].unseen),
        "滚离底部时新内容应标记新消息"
    );
    assert!(
        cx.debug_bounds("wb-jump-latest").is_some(),
        "新消息到达后按钮仍在"
    );

    cx.simulate_click(jump.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let (offset, max) = scroll_state(cx, &view, &session_id);
    assert!(
        max > px(0.0) && (max + offset).abs() <= px(4.0),
        "点击跳到最新后应回到底部：offset {offset} / max {max}"
    );
    view.read_with(cx, |view, _| {
        let chat = &view.chats[&session_id];
        assert!(chat.stick, "点击后恢复贴底");
        assert!(!chat.unseen, "点击后清掉新消息指示");
    });
}

#[gpui_kit::test]
fn selection_quote_pill_adds_chip_and_esc_removes_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut chat = ChatState::new();
    chat.blocks.push(Block::Assistant(AssistantBlock {
        text: "这是助手回复里的真实原文".to_string(),
        thinking: String::new(),
        thinking_open: false,
        streaming: false,
        usage: None,
        duration_ms: 0,
        message_id: None,
        created_at: None,
    }));
    chat.loaded = true;
    let (view, cx, session_id) = static_session_view(cx, &dir, "引用测试", chat);

    view.update(cx, |view, cx| {
        view.set_pending_quote_selection(
            &session_id,
            QuoteRole::Assistant,
            "  这是助手回复里的真实原文  ",
        );
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.debug_bounds("wb-quote-selection")
        .expect("选中消息文本后应出现待引用条");
    let apply = cx
        .debug_bounds("wb-quote-selection-apply")
        .expect("待引用条应有引用按钮");
    cx.simulate_click(apply.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let chip = view
        .read_with(cx, |view, _| view.composer_quote.clone())
        .expect("点击引用后应生成芯片");
    assert_eq!(chip.0, session_id);
    assert_eq!(chip.1.text(), "这是助手回复里的真实原文");
    assert!(
        cx.debug_bounds("wb-quote-selection").is_none(),
        "引用后待引用条应收起"
    );
    assert!(
        cx.debug_bounds("wb-composer-quote").is_some(),
        "Composer 输入框上方应显示可移除的引用芯片"
    );
    let composer_focus = view.read_with(cx, |view, cx| {
        view.composer_state(cx).read(cx).focus_handle(cx)
    });
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        Some(composer_focus),
        "引用后焦点应回到 Composer 输入框"
    );

    // 真实按键派发（不是直接调 handle_composer_key）：焦点在输入框时 Esc 清芯片。
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.composer_quote.is_none()),
        "真实 Esc 应清除引用芯片"
    );
    assert!(cx.debug_bounds("wb-composer-quote").is_none());

    // 芯片上的 × 同样能移除芯片并把焦点还给输入框。
    view.update(cx, |view, cx| {
        view.composer_quote = Some((
            session_id.clone(),
            super::selection_quote::QuoteChip::new("助手原话", QuoteRole::Assistant).expect("芯片"),
        ));
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let remove = cx
        .debug_bounds("wb-composer-quote-remove")
        .expect("引用芯片应带移除按钮");
    cx.simulate_click(remove.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(view.read_with(cx, |view, _| view.composer_quote.is_none()));
    assert!(cx.debug_bounds("wb-composer-quote").is_none());
}

#[gpui_kit::test]
fn find_escape_keeps_quote_chip_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut chat = ChatState::new();
    chat.blocks.push(Block::Assistant(AssistantBlock {
        text: "Apple pie 与被引用的原文".to_string(),
        thinking: String::new(),
        thinking_open: false,
        streaming: false,
        usage: None,
        duration_ms: 0,
        message_id: None,
        created_at: None,
    }));
    chat.loaded = true;
    let (view, cx, session_id) = static_session_view(cx, &dir, "查找与引用", chat);
    view.update(cx, |view, cx| {
        view.composer_quote = Some((
            session_id.clone(),
            super::selection_quote::QuoteChip::new("被引用的原文", QuoteRole::Assistant)
                .expect("芯片"),
        ));
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-composer-quote").is_some());

    // 打开查找条后按一次 Esc：只关闭查找条，引用芯片保留。
    cx.simulate_keystrokes("secondary-f");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.find_open),
        "Cmd/Ctrl+F 应打开查找条"
    );
    assert!(cx.debug_bounds("wb-find-bar").is_some());
    assert!(view.read_with(cx, |view, _| view.composer_quote.is_some()));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        !view.read_with(cx, |view, _| view.find_open),
        "一次 Esc 应关闭查找条"
    );
    assert!(cx.debug_bounds("wb-find-bar").is_none());
    assert!(
        view.read_with(cx, |view, _| view.composer_quote.is_some()),
        "关闭查找条不应顺带清掉引用芯片"
    );
    assert!(cx.debug_bounds("wb-composer-quote").is_some());

    // 再按一次 Esc 才清掉引用芯片。
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(view.read_with(cx, |view, _| view.composer_quote.is_none()));
}

#[gpui_kit::test]
fn rendered_selection_quotes_from_anchor_and_focuses_composer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let mut config = AppConfig::default();
    config.appearance.reduce_motion = true;
    let app_state =
        cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::new(RefCell::new(None));
    let build_slot = slot.clone();
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(app_state, None, window, cx));
        *build_slot.borrow_mut() = Some(view.clone());
        Root::new(view, window, cx)
    });
    let view = slot.borrow().clone().expect("工作台实体已创建");
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("selection-workspace");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new("selection", workspace_root.to_string_lossy().to_string());
    let session = Session::new(&workspace.id, "workbench", "选区测试");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.blocks.push(Block::Assistant(AssistantBlock {
        text: "这是一段可以被鼠标拖选的助手回复正文，用来验证真实选区引用。".to_string(),
        thinking: String::new(),
        thinking_open: false,
        streaming: false,
        usage: None,
        duration_ms: 0,
        message_id: None,
        created_at: None,
    }));
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let block = cx.debug_bounds("wb-assistant-block-0").expect("助手消息块");
    let start = point(block.left() + px(8.), block.top() + px(10.));
    let inside_end = point(block.left() + px(260.), block.top() + px(10.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(inside_end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(inside_end, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let pending = view
        .read_with(cx, |view, _| {
            view.pending_quote_selection
                .as_ref()
                .map(|pending| (pending.role, pending.text.clone()))
        })
        .expect("真实拖选后应出现待引用选区");
    assert_eq!(pending.0, QuoteRole::Assistant, "起点在助手消息块");
    assert!(
        pending.1.chars().count() > 2,
        "应读取真实渲染选区文本：{:?}",
        pending.1
    );

    let composer_focus = view.read_with(cx, |view, cx| {
        view.composer_state(cx).read(cx).focus_handle(cx)
    });
    let text_focus = cx.update(|window, cx| window.focused(cx));
    assert_ne!(
        text_focus,
        Some(composer_focus.clone()),
        "选中消息文本后焦点应在消息 TextView 上"
    );
    let apply = cx
        .debug_bounds("wb-quote-selection-apply")
        .expect("待引用条应有引用按钮");
    cx.simulate_click(apply.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        Some(composer_focus.clone()),
        "点引用后焦点应回到 Composer 输入框"
    );
    assert!(view.read_with(cx, |view, _| view.composer_quote.is_some()));

    // 焦点在消息 TextView 上时，真实 Esc 也要清掉引用芯片（根捕获兜底）。
    view.update(cx, |view, cx| {
        view.composer_quote = Some((
            session_id.clone(),
            super::selection_quote::QuoteChip::new("助手原话", QuoteRole::Assistant).expect("芯片"),
        ));
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.simulate_click(start, Modifiers::default());
    cx.run_until_parked();
    assert_ne!(
        cx.update(|window, cx| window.focused(cx)),
        Some(composer_focus),
        "单击消息文本后焦点应在消息 TextView 上"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.composer_quote.is_none()),
        "焦点在消息 TextView 上时 Esc 也应清除引用芯片"
    );

    // 从消息文本拖到消息块外的对话流空白处松手：仍应生成待引用条且角色取自起点。
    let gap_end = point(start.x + px(140.), block.bottom() + px(30.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(gap_end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(gap_end, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let pending = view
        .read_with(cx, |view, _| {
            view.pending_quote_selection
                .as_ref()
                .map(|pending| (pending.role, pending.text.clone()))
        })
        .expect("在消息块外松手也应保留待引用条");
    assert_eq!(pending.0, QuoteRole::Assistant, "角色取锚点所在的助手块");
    assert!(!pending.1.is_empty());
}

#[gpui_kit::test]
fn sending_with_quote_chip_injects_context_and_clears_chip(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("quote-send");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = view.update(cx, |view, _| {
        view.store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区")
    });
    let session_id = view.update(cx, |view, cx| {
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("quote-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话已是当前会话")
    });

    // 第一条让会话进入 Running；第二条走排队路径，验证真实引用上下文随消息发送。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.home_composer.update(cx, |state, cx| {
                state.set_value("第一条".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer_quote = Some((
                session_id.clone(),
                super::selection_quote::QuoteChip::new("助手原话", QuoteRole::Assistant)
                    .expect("芯片"),
            ));
            view.composer.update(cx, |state, cx| {
                state.set_value("请解释这段".to_string(), window, cx);
            });
            view.send_prompt(window, cx);
        });
    });
    let (queued, chip) = view.read_with(cx, |view, _| {
        (
            view.queued
                .get(&session_id)
                .and_then(|queue| queue.front())
                .map(|prompt| prompt.text.clone()),
            view.composer_quote.clone(),
        )
    });
    let queued = queued.expect("引用消息应入队");
    assert!(
        queued.contains("> 引用自助手消息："),
        "应带来源标注：{queued}"
    );
    assert!(queued.contains("> 助手原话"));
    assert!(queued.ends_with("\n\n请解释这段"));
    assert!(chip.is_none(), "发送成功后应清空引用芯片");
}

#[gpui_kit::test]
fn link_click_opens_confirm_dialog_and_esc_cancels(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut chat = ChatState::new();
    chat.blocks.push(Block::Assistant(AssistantBlock {
        text: "参考 [示例](https://example.com/path)".to_string(),
        thinking: String::new(),
        thinking_open: false,
        streaming: false,
        usage: None,
        duration_ms: 0,
        message_id: None,
        created_at: None,
    }));
    chat.loaded = true;
    let (view, cx, session_id) = static_session_view(cx, &dir, "链接测试", chat);

    let long_url = format!("https://example.com/{}", "a".repeat(120));
    view.update(cx, |view, cx| {
        view.link_clicks
            .lock()
            .expect("链接队列")
            .push((session_id.clone(), long_url.clone()));
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.debug_bounds("wb-link-confirm")
        .expect("点击链接后应弹出确认框");
    cx.debug_bounds("wb-link-confirm-open")
        .expect("http(s) 链接应提供打开按钮");
    cx.debug_bounds("wb-link-confirm-copy")
        .expect("确认框应提供复制链接");
    assert!(view.read_with(cx, |view, _| {
        view.link_confirm
            .as_ref()
            .is_some_and(|state| state.url() == Some(long_url.as_str()) && state.is_truncated())
    }));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.link_confirm.is_none()),
        "Esc 应关闭确认框"
    );
    assert!(cx.debug_bounds("wb-link-confirm").is_none());

    view.update(cx, |view, cx| {
        view.link_clicks
            .lock()
            .expect("链接队列")
            .push((session_id.clone(), "javascript:alert(1)".to_string()));
        cx.notify();
    });
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    cx.debug_bounds("wb-link-confirm")
        .expect("不支持的协议也给出说明");
    assert!(
        cx.debug_bounds("wb-link-confirm-open").is_none(),
        "不支持的协议不提供打开按钮"
    );
}

/// 会话大纲：真实条目（用户首行 + 助手标题）、折叠与点击跳转；无消息时如实隐藏。
#[gpui_kit::test]
fn session_outline_lists_prompts_and_headings_collapses_and_jumps(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut chat = ChatState::new();
    for index in 0..15 {
        chat.blocks.push(Block::User {
            text: format!("用户提示 {index}\n第二行不进标题"),
            message_id: None,
            created_at: None,
        });
        chat.blocks.push(Block::Assistant(AssistantBlock {
            text: format!(
                "## 小节 {index}\n{}",
                "这是一段用来撑高对话流的说明文字。".repeat(3)
            ),
            thinking: String::new(),
            thinking_open: false,
            streaming: false,
            usage: None,
            duration_ms: 0,
            message_id: None,
            created_at: None,
        }));
    }
    chat.loaded = true;
    let (view, cx, session_id) = static_session_view(cx, &dir, "大纲测试", chat);

    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let panel = cx
        .debug_bounds("wb-outline")
        .expect("有消息时应渲染大纲窄轨");
    let chat_bounds = cx.debug_bounds("wb-chat").expect("对话区容器");
    let collapsed_row0 = cx.debug_bounds("wb-user-row-0").expect("首条消息行");
    assert!(
        (panel.left() - chat_bounds.left()).abs() <= px(1.0),
        "收起的大纲窄轨应贴合对话区最左边缘：panel {panel:?} chat {chat_bounds:?}"
    );
    assert!(
        (panel.center().y - chat_bounds.center().y).abs() <= px(2.0),
        "收起的大纲窄轨应在对话区垂直居中：panel {panel:?} chat {chat_bounds:?}"
    );
    assert!(
        cx.debug_bounds("wb-outline-toggle").is_none(),
        "收起的窄轨不带多余的展开箭头按钮"
    );
    assert!(
        panel.right() <= collapsed_row0.left(),
        "收起的窄轨不得压住首条消息：panel {panel:?} row {collapsed_row0:?}"
    );
    assert!(
        cx.debug_bounds("wb-outline-entry-0").is_none(),
        "默认收起时不展开条目列表"
    );
    assert!(
        cx.debug_bounds("wb-outline-dash-29").is_some(),
        "收起的窄轨应逐条画出可点击的短条"
    );
    assert_eq!(
        view.read_with(cx, |view, _| view.outline_active),
        29,
        "贴底时激活最后一段"
    );

    // 展开：右键点击窄轨（或触发 toggle_outline），列表列出用户提示与助手 Markdown 标题。
    cx.simulate_mouse_down(panel.center(), MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(view.read_with(cx, |view, _| view.outline_open));
    assert!(
        !view.read_with(cx, |view, _| view
            .outline_presence
            .is_running(Instant::now())),
        "reduce_motion 下大纲展开应瞬切，不留下动画帧"
    );
    assert!(
        cx.debug_bounds("wb-outline-entry-0").is_some(),
        "应列出用户提示条目"
    );
    assert!(
        cx.debug_bounds("wb-outline-entry-1").is_some(),
        "应列出助手 Markdown 标题条目"
    );
    let expanded_panel = cx.debug_bounds("wb-outline").expect("展开的大纲侧栏");
    let expanded_row0 = cx
        .debug_bounds("wb-user-row-0")
        .expect("展开后的首条消息行");
    assert!(
        (expanded_panel.size.width - px(outline::OUTLINE_PANEL_WIDTH)).abs() <= px(1.0),
        "展开侧栏宽度应达到固定侧栏宽度：{:?}",
        expanded_panel
    );
    assert!(
        expanded_panel.right() <= expanded_row0.left(),
        "展开侧栏不得压住首条消息：panel {expanded_panel:?} row {expanded_row0:?}"
    );
    assert!(
        expanded_row0.left() > collapsed_row0.left() + px(80.),
        "展开大纲时正文应右移让位：collapsed {collapsed_row0:?} expanded {expanded_row0:?}"
    );
    let expanded_composer = cx.debug_bounds("wb-composer").expect("输入框");
    assert!(
        (expanded_composer.left() - expanded_row0.left()).abs() <= px(1.0),
        "展开大纲时输入框左缘应与正文左缘对齐：composer {expanded_composer:?} row {expanded_row0:?}"
    );

    // 折叠后列表收起，标题按钮与窄轨仍在。
    let toggle = cx.debug_bounds("wb-outline-toggle").expect("折叠按钮");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(!view.read_with(cx, |view, _| view.outline_open));
    assert!(
        cx.debug_bounds("wb-outline-entry-0").is_none(),
        "折叠后条目应收起"
    );
    assert!(
        cx.debug_bounds("wb-outline-toggle").is_none(),
        "折叠后窄轨不再保留箭头按钮"
    );
    assert!(
        cx.debug_bounds("wb-outline-dash-0").is_some(),
        "折叠后回到窄轨"
    );
    let folded_row0 = cx
        .debug_bounds("wb-user-row-0")
        .expect("折叠后的首条消息行");
    let folded_panel = cx.debug_bounds("wb-outline").expect("折叠后的窄轨");
    assert!(
        folded_panel.right() <= folded_row0.left(),
        "折叠后窄轨仍不压住首条消息"
    );
    assert!(
        (folded_row0.left() - collapsed_row0.left()).abs() <= px(1.0),
        "折叠后正文回到窄轨留白：{:?} vs {:?}",
        collapsed_row0,
        folded_row0
    );

    // 再次展开并点击首条：滚到顶部并高亮首条。
    cx.simulate_mouse_down(
        folded_panel.center(),
        MouseButton::Right,
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let entry0 = cx.debug_bounds("wb-outline-entry-0").expect("首条条目");
    cx.simulate_click(entry0.center(), Modifiers::default());
    cx.run_until_parked();
    for _ in 0..3 {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }
    let (offset, max) = scroll_state(cx, &view, &session_id);
    assert!(max > px(0.0), "长对话应有滚动行程");
    assert!(
        f32::from(offset) > f32::from(-max) + 100.0,
        "点击大纲首条应把对话流滚离底部：offset {offset} / max {max}"
    );
    view.read_with(cx, |view, _| {
        assert!(!view.chats[&session_id].stick, "跳转后暂停自动贴底");
        assert_eq!(view.outline_active, 0, "点击后激活首条");
        assert!(!view.outline_open, "跳转后收起到窄轨");
    });
    assert!(
        cx.debug_bounds("wb-outline-entry-0").is_none(),
        "跳转后大纲卡应收起"
    );
    assert!(
        cx.debug_bounds("wb-outline-dash-0").is_some(),
        "跳转后窄轨仍显示当前段"
    );
}

/// 默认动效下大纲侧栏有有限的宽度过渡（先处于动画中，播完后达到完整宽度）；
/// reduce_motion 下瞬切（由主用例断言不调度帧）。
#[gpui_kit::test]
fn outline_expansion_has_finite_width_transition(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));
    let workspace_root = dir.path().join("outline-motion");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let workspace = Workspace::new(
        "outline-motion",
        workspace_root.to_string_lossy().to_string(),
    );
    let session = Session::new(&workspace.id, "workbench", "大纲动效");
    let session_id = session.id.clone();
    let workspace_id = workspace.id.clone();
    let mut chat = ChatState::new();
    chat.blocks.push(Block::User {
        text: "第一条消息".to_string(),
        message_id: None,
        created_at: None,
    });
    chat.blocks.push(Block::Assistant(AssistantBlock {
        text: "## 小节\n这是一段用来撑高对话流的说明文字。".repeat(3),
        thinking: String::new(),
        thinking_open: false,
        streaming: false,
        usage: None,
        duration_ms: 0,
        message_id: None,
        created_at: None,
    }));
    chat.loaded = true;
    view.update(cx, |view, cx| {
        view.nodes = vec![WorkspaceNode {
            workspace,
            sessions: vec![session],
        }];
        view.active_workspace = Some(workspace_id);
        view.active_session = Some(session_id.clone());
        view.chats.insert(session_id.clone(), chat);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let rail = cx.debug_bounds("wb-outline").expect("收起的大纲窄轨");
    // 以点击时刻采样：并行测试负载下 `run_until_parked` 可能晚于 160ms 过渡结束，
    // 用点击前的时间戳仍能验证「默认动效启动了有限过渡」而非瞬切。
    let clicked_at = Instant::now();
    cx.simulate_mouse_down(rail.center(), MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.outline_open));
    assert!(
        view.read_with(cx, |view, _| view.outline_presence.is_running(clicked_at)),
        "默认动效下展开应启动有限宽度过渡"
    );

    // 过渡播放完成后达到固定侧栏宽度，正文已右移让位。
    std::thread::sleep(std::time::Duration::from_millis(220));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        !view.read_with(cx, |view, _| view
            .outline_presence
            .is_running(Instant::now())),
        "有限过渡播完应停止调度，不常驻动画"
    );
    let panel = cx.debug_bounds("wb-outline").expect("展开侧栏");
    let row0 = cx.debug_bounds("wb-user-row-0").expect("首条消息行");
    assert!(
        (panel.size.width - px(outline::OUTLINE_PANEL_WIDTH)).abs() <= px(1.0),
        "过渡结束宽度应落在固定侧栏宽度：{:?}",
        panel
    );
    assert!(
        panel.right() <= row0.left(),
        "过渡完成后侧栏仍不压住正文：panel {panel:?} row {row0:?}"
    );
}

#[gpui_kit::test]
fn session_outline_hides_when_there_are_no_messages(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("临时目录");
    let mut chat = ChatState::new();
    chat.loaded = true;
    chat.blocks.push(Block::Notice {
        text: "系统提示".to_string(),
    });
    let (_view, cx, _session_id) = static_session_view(cx, &dir, "空大纲", chat);
    assert!(
        cx.debug_bounds("wb-outline").is_none(),
        "没有可列消息时不渲染大纲"
    );
}

/// 发送键长按：阈值前松手照旧直发；450ms 到点打开「立即发送 / 排队 / 取消」菜单，
/// 松手不发送；空闲选「排队」进入既有队列并以暂停态的诚实卡片展示。
#[gpui_kit::test]
fn send_long_press_menu_plain_click_queue_and_steer(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let mut app_config = AppConfig::default();
    app_config.appearance.reduce_motion = true;
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, app_config)));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let session_id = view.update(cx, |view, cx| {
        let workspace = view
            .store
            .as_ref()
            .expect("测试用 store 应已打开")
            .add_workspace(&workspace_root)
            .expect("添加工作区");
        let session = view
            .store
            .as_ref()
            .expect("store")
            .create_session(&workspace.id)
            .expect("创建会话");
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("outline-send-test-agent".to_string())
        });
        view.active_workspace = Some(workspace.id.clone());
        view.active_session = Some(session.id.clone());
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("已有消息".to_string());
        chat.status = SessionStatus::Idle;
        view.chats.insert(session.id.clone(), chat);
        view.statuses
            .insert(session.id.clone(), SessionStatus::Idle);
        view.queued_loaded.insert(session.id.clone());
        cx.notify();
        session.id
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.engine.borrow().is_some()),
        "真实配置目录应带引擎"
    );
    // 本用例测试的是视图层长按菜单与发送命令派发（后续引擎事件均通过 `apply_engine_events` 手工注入）。
    // 关闭后台引擎线程并停掉事件泵，保留 `view.engine` 句柄为 `Some`，避免不存在的假预设
    // `"outline-send-test-agent"` 异步回传 `Status::Error`——一旦它在步骤 4/4c 按下发送键前后
    // 落地，`wb-composer-stop` 消失会让 `wb-composer-send` 右移 36px，导致命中落空或悬停离开取消计时。
    view.update(cx, |view, _| {
        if let Some(handle) = view.engine.borrow().as_ref() {
            handle.shutdown_all();
        }
        view.engine_pump = None;
    });

    let user_count = |cx: &mut VisualTestContext, session_id: &str| -> usize {
        view.read_with(cx, |view, _| {
            view.chats[session_id]
                .blocks
                .iter()
                .filter(|block| matches!(block, Block::User { .. }))
                .count()
        })
    };
    let queued_len = |cx: &mut VisualTestContext, session_id: &str| -> usize {
        view.read_with(cx, |view, _| {
            view.queued
                .get(session_id)
                .map(std::collections::VecDeque::len)
                .unwrap_or(0)
        })
    };
    let composer_text = |cx: &mut VisualTestContext| -> String {
        view.read_with(cx, |view, cx| view.composer.read(cx).value().to_string())
    };
    let set_composer = |cx: &mut VisualTestContext, text: &str| {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.composer.update(cx, |state, cx| {
                    state.set_value(text.to_string(), window, cx)
                });
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    };
    let hold_ms = super::outline::HOLD_MS;

    // 1. 普通点击：阈值前松手照旧立即发送。
    set_composer(cx, "直接发送");
    let send = cx.debug_bounds("wb-composer-send").expect("发送键");
    cx.simulate_click(send.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(user_count(cx, &session_id), 2, "普通点击应立即派发");
    assert_eq!(composer_text(cx), "");
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running)
    );

    // 2. 空闲时按住发送键：450ms 到点才弹菜单，松手不发送。
    view.update(cx, |view, cx| {
        view.statuses
            .insert(session_id.clone(), SessionStatus::Idle);
        view.chats.get_mut(&session_id).expect("会话").status = SessionStatus::Idle;
        cx.notify();
    });
    set_composer(cx, "排队消息");
    let send = cx.debug_bounds("wb-composer-send").expect("发送键");
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-send-menu").is_none(),
        "未到 450ms 不得打开菜单"
    );
    cx.executor()
        .advance_clock(hold_ms - std::time::Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-send-menu").is_none(),
        "阈值前不得打开菜单"
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(160));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-send-menu").is_some(),
        "按住 450ms 应打开发送菜单"
    );
    assert!(
        cx.debug_bounds("wb-send-menu-now").is_some()
            && cx.debug_bounds("wb-send-menu-queue").is_some()
            && cx.debug_bounds("wb-send-menu-cancel").is_some(),
        "菜单应含立即发送 / 排队 / 取消"
    );
    assert_eq!(user_count(cx, &session_id), 2, "打开菜单不得直接发送");
    assert_eq!(composer_text(cx), "排队消息");
    let menu_queue = cx.debug_bounds("wb-send-menu-queue").expect("排队项");

    // 在菜单打开时松手：点击被吞掉，菜单与输入保持原样。
    cx.simulate_mouse_up(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(user_count(cx, &session_id), 2, "长按后的松手不得发送");
    assert_eq!(composer_text(cx), "排队消息");
    assert!(cx.debug_bounds("wb-send-menu").is_some());

    // 3. 选「排队」：空闲也入队、清空输入、展示诚实的暂停态排队卡片。
    view.update(cx, |view, cx| {
        view.statuses
            .insert(session_id.clone(), SessionStatus::Idle);
        view.chats.get_mut(&session_id).expect("会话").status = SessionStatus::Idle;
        cx.notify();
    });
    cx.simulate_click(menu_queue.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(queued_len(cx, &session_id), 1, "空闲选排队应进入队列");
    assert_eq!(composer_text(cx), "");
    view.read_with(cx, |view, _| {
        let queue = view.queued.get(&session_id).expect("队列");
        assert_eq!(queue[0].text, "排队消息");
        assert!(
            view.queued_paused.contains(&session_id),
            "空闲排队不应声称本轮结束后自动发送"
        );
    });
    assert_eq!(user_count(cx, &session_id), 2, "排队不得立即派发");
    assert!(
        cx.debug_bounds("wb-queue-card-1").is_some(),
        "应展示排队卡片"
    );
    assert!(
        cx.debug_bounds("wb-queue-resume").is_some(),
        "空闲排队卡片应提供「继续发送」"
    );
    assert!(
        cx.debug_bounds("wb-send-menu").is_none(),
        "选完菜单项应关闭菜单"
    );

    // 点「继续发送」：队首发出并进入 Running。
    let resume = cx.debug_bounds("wb-queue-resume").expect("继续发送");
    cx.simulate_click(resume.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(queued_len(cx, &session_id), 0);
    assert_eq!(user_count(cx, &session_id), 3);
    assert_eq!(
        view.read_with(cx, |view, _| view.statuses.get(&session_id).copied()),
        Some(SessionStatus::Running)
    );

    // 4. 运行中长按选「立即发送」：按既有规则下发 SteerPrompt，不产生幻影用户消息。
    set_composer(cx, "立即插话");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let send = cx
        .debug_bounds("wb-composer-send")
        .expect("运行中有内容时仍应提供发送键");
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.executor()
        .advance_clock(hold_ms + std::time::Duration::from_millis(60));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let menu_now = cx.debug_bounds("wb-send-menu-now").expect("立即发送项");
    cx.simulate_click(menu_now.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        view.read_with(cx, |view, _| view.sent_commands.iter().any(|command| {
            matches!(
                command,
                EngineCmd::SteerPrompt { session_id: sid, text }
                    if sid == &session_id && text == "立即插话"
            )
        })),
        "运行中立即发送应下发 SteerPrompt"
    );
    assert_eq!(composer_text(cx), "");
    assert_eq!(user_count(cx, &session_id), 3, "插话不新增幻影用户消息");
    let steer_id = view
        .read_with(cx, |view, _| view.pending_steer.get(&session_id).copied())
        .expect("应记录在途插话");
    assert!(steer_id > 0, "直接插话应复用真实排队 id，便于失败回退");
    view.read_with(cx, |view, _| {
        let queued = view.queued.get(&session_id).expect("插话期间保留队列项");
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].id, steer_id);
        assert_eq!(queued[0].text, "立即插话");
    });

    // 4b. NotRunning：队列项保留并按既有规则在空闲时回退派发，文本不丢。
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.statuses
            .insert(session_id.clone(), SessionStatus::Idle);
        view.chats.get_mut(&session_id).expect("会话").status = SessionStatus::Idle;
        cx.notify();
    });
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::SteerOutcome {
                session_id: sid.clone(),
                outcome: Some(SteerResult::NotRunning),
                error: None,
            }],
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(
        queued_len(cx, &session_id),
        0,
        "NotRunning 后队列项应被回退派发"
    );
    assert_eq!(user_count(cx, &session_id), 4, "回退派发应把用户消息发出去");
    assert!(
        view.read_with(cx, |view, _| {
            view.chats[&session_id]
                .blocks
                .iter()
                .any(|block| matches!(block, Block::User { text, .. } if text == "立即插话"))
        }),
        "NotRunning 回退应把插话文本以普通用户消息派发"
    );

    // 4c. 错误结果：不静默丢弃，队列项保留并如实提示失败原因。
    set_composer(cx, "错误插话");
    let send = cx
        .debug_bounds("wb-composer-send")
        .expect("运行中有内容时仍应提供发送键");
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.executor()
        .advance_clock(hold_ms + std::time::Duration::from_millis(20));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let menu_now = cx.debug_bounds("wb-send-menu-now").expect("立即发送项");
    cx.simulate_click(menu_now.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let error_steer_id = view
        .read_with(cx, |view, _| view.pending_steer.get(&session_id).copied())
        .expect("错误路径前应有在途插话");
    assert!(error_steer_id > steer_id);
    let sid = session_id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::SteerOutcome {
                session_id: sid,
                outcome: None,
                error: Some("boom".to_string()),
            }],
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    view.read_with(cx, |view, _| {
        assert!(!view.pending_steer.contains_key(&session_id));
        let texts: Vec<&str> = view
            .queued
            .get(&session_id)
            .map(|queue| queue.iter().map(|prompt| prompt.text.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(texts, vec!["错误插话"], "错误结果应保留排队项，不丢文本");
        assert!(
            view.chats[&session_id].blocks.iter().any(|block| matches!(
                block,
                Block::Notice { text } if text.contains("插话失败：boom")
            )),
            "错误结果应留下如实提示"
        );
    });
}

/// 首页输入卡同样支持长按菜单：空闲选「排队」进入既有队列并在首页展示诚实卡片。
#[gpui_kit::test]
fn home_send_long_press_queues_idle_prompt_with_honest_card(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let mut app_config = AppConfig::default();
    app_config.appearance.reduce_motion = true;
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, app_config)));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let session_id = view.update(cx, |view, cx| {
        let workspace = view
            .store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("工作区");
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("outline-home-test-agent".to_string())
        });
        view.create_session(&workspace.id, cx);
        view.active_session.clone().expect("草稿会话")
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.home_composer.update(cx, |state, cx| {
                state.set_value("首页排队消息".to_string(), window, cx);
            });
        });
        let _ = window.draw(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let send = cx
        .debug_bounds("wb-composer-send-round")
        .expect("首页圆形发送键");
    cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
    cx.executor()
        .advance_clock(super::outline::HOLD_MS + std::time::Duration::from_millis(20));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let queue_item = cx
        .debug_bounds("wb-send-menu-queue")
        .expect("首页长按应打开发送菜单");
    cx.simulate_click(queue_item.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    view.read_with(cx, |view, cx| {
        let queue = view.queued.get(&session_id).expect("首页排队应进入队列");
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].text, "首页排队消息");
        assert!(view.queued_paused.contains(&session_id));
        assert!(
            view.home_composer.read(cx).value().is_empty(),
            "排队后首页输入应清空"
        );
        assert!(
            view.chats
                .get(&session_id)
                .is_none_or(|chat| chat.blocks.is_empty()),
            "排队不得立即生成用户消息"
        );
    });
    assert!(
        cx.debug_bounds("wb-queue").is_some(),
        "首页也应如实展示排队卡片"
    );
    assert!(cx.debug_bounds("wb-queue-resume").is_some());
}

/// 发送菜单：外部按下关闭菜单；按住期间指针离开发送键会取消计时，不弹菜单。
#[gpui_kit::test]
fn send_menu_dismisses_on_outside_press_and_cancels_hold_on_leave(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let mut app_config = AppConfig::default();
    app_config.appearance.reduce_motion = true;
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, app_config)));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let workspace_root = dir.path().join("tst");
    std::fs::create_dir_all(&workspace_root).expect("工作区目录");
    let session_id = view.update(cx, |view, cx| {
        let workspace = view
            .store
            .as_ref()
            .expect("store")
            .add_workspace(&workspace_root)
            .expect("工作区");
        let session = view
            .store
            .as_ref()
            .expect("store")
            .create_session(&workspace.id)
            .expect("会话");
        view.reload(cx);
        view.set_composer_pref(cx, |settings| {
            settings.composer_agent_id = Some("outline-dismiss-test-agent".to_string())
        });
        view.active_workspace = Some(workspace.id.clone());
        view.active_session = Some(session.id.clone());
        let mut chat = ChatState::new();
        chat.loaded = true;
        chat.push_user("已有消息".to_string());
        chat.status = SessionStatus::Idle;
        view.chats.insert(session.id.clone(), chat);
        view.statuses
            .insert(session.id.clone(), SessionStatus::Idle);
        view.queued_loaded.insert(session.id.clone());
        cx.notify();
        session.id
    });
    cx.run_until_parked();
    let hold_ms = super::outline::HOLD_MS;
    let user_count = |cx: &mut VisualTestContext, session_id: &str| -> usize {
        view.read_with(cx, |view, _| {
            view.chats[session_id]
                .blocks
                .iter()
                .filter(|block| matches!(block, Block::User { .. }))
                .count()
        })
    };

    // 1. 外部按下关闭菜单：输入、队列与消息都保持原样。
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.composer.update(cx, |state, cx| {
                state.set_value("保持输入".to_string(), window, cx);
            });
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let send = cx.debug_bounds("wb-composer-send").expect("发送键");
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.executor()
        .advance_clock(hold_ms + std::time::Duration::from_millis(20));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-send-menu").is_some(), "长按应打开菜单");
    cx.simulate_mouse_up(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-send-menu").is_some(), "松手不关菜单");

    // 1a. 菜单打开时再次按发送键：只收起菜单，吞掉这次点击且不重新计时。
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_click(send.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-send-menu").is_none(),
        "再按发送键应只收起菜单"
    );
    cx.executor()
        .advance_clock(hold_ms + std::time::Duration::from_millis(50));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-send-menu").is_none(),
        "拦下的这次按下不得重新开始长按计时"
    );
    view.read_with(cx, |view, cx| {
        assert!(!view.send_hold.is_menu_open());
        assert!(!view.send_hold.is_pressing());
        assert!(!view.send_click_suppressed, "抑制标记应被这次点击消费");
        assert_eq!(view.composer.read(cx).value(), "保持输入");
        assert!(view
            .queued
            .get(&session_id)
            .is_none_or(|queue| queue.is_empty()));
    });
    assert_eq!(user_count(cx, &session_id), 1, "再按发送键不得发送消息");

    // 1b. 重开菜单后点击菜单外区域：关闭菜单，输入、队列与消息都保持原样。
    let send = cx.debug_bounds("wb-composer-send").expect("发送键");
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.executor()
        .advance_clock(hold_ms + std::time::Duration::from_millis(20));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(cx.debug_bounds("wb-send-menu").is_some(), "重开菜单");
    cx.simulate_mouse_up(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let transcript = cx.debug_bounds("wb-transcript").expect("对话流");
    let outside = point(transcript.center().x, transcript.top() + px(120.));
    cx.simulate_mouse_move(outside, None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_click(outside, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-send-menu").is_none(),
        "外部按下应关闭发送菜单"
    );
    view.read_with(cx, |view, cx| {
        assert!(!view.send_hold.is_menu_open());
        assert_eq!(view.composer.read(cx).value(), "保持输入");
        assert!(view
            .queued
            .get(&session_id)
            .is_none_or(|queue| queue.is_empty()));
    });
    assert_eq!(user_count(cx, &session_id), 1, "外部点击不得发送消息");

    // 2. 按住期间指针离开发送键：计时取消，超过 450ms 也不弹菜单、不发送。
    let send = cx.debug_bounds("wb-composer-send").expect("发送键");
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_down(send.center(), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |view, _| view.send_hold.is_pressing()),
        "按下后应进入计时态"
    );
    let transcript = cx.debug_bounds("wb-transcript").expect("对话流");
    let away = point(transcript.center().x, transcript.top() + px(120.));
    cx.simulate_mouse_move(away, Some(MouseButton::Left), Modifiers::default());
    cx.run_until_parked();
    assert!(
        !view.read_with(cx, |view, _| view.send_hold.is_pressing()),
        "指针离开发送键应取消长按计时"
    );
    cx.executor()
        .advance_clock(hold_ms + std::time::Duration::from_millis(50));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-send-menu").is_none(),
        "离开发送键后不得弹出菜单"
    );
    cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.composer.read(cx).value(), "保持输入");
    });
    assert_eq!(user_count(cx, &session_id), 1, "离开后松手不得发送");

    // 3. 抑制只作用于那一次再按：之后的普通点击仍照旧立即发送。
    let send = cx.debug_bounds("wb-composer-send").expect("发送键");
    cx.simulate_mouse_move(send.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_click(send.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert_eq!(user_count(cx, &session_id), 2, "后续普通点击应立即发送");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.composer.read(cx).value(), "");
    });
}

/// 子智能体栏：真实委托表行驱动头部计数 + 行状态；引擎事件推进状态；
/// 折叠 / 展开瞬时（reduce_motion）；缺失子会话给诚实提示；点击切到子会话。
#[gpui_kit::test]
fn subagent_bar_lists_real_delegations_updates_and_reveals_child(cx: &mut TestAppContext) {
    use melody_engine::TurnUsage;

    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let mut config = AppConfig::default();
    config.appearance.reduce_motion = true;
    let app_state =
        cx.update(|cx| cx.new(|_| AppState::new(blocked_config_store(dir.path()), config)));
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
    cx.simulate_resize(size(px(WINDOW_W), px(WINDOW_H)));

    let store = WorkbenchStore::open_in_memory().expect("内存库");
    let workspace = store
        .add_workspace(Path::new("/tmp/melody-m63-subagent"))
        .expect("工作区");
    let parent = store.create_session(&workspace.id).expect("父会话");
    store
        .rename_session(&parent.id, "父会话")
        .expect("父会话标题");
    let child = Session::new(&workspace.id, "codex", "委派子会话");
    store.insert_session(&child).expect("子会话");
    let mut running = Delegation::new("del-1", "codex", "检查登录流程的并发问题");
    running.parent_session_id = Some(parent.id.clone());
    running.workspace_id = Some(workspace.id.clone());
    running.agent_name = "Codex CLI".to_string();
    running.child_session_id = Some(child.id.clone());
    running.status = "running".to_string();
    running.message = Some("已派出".to_string());
    running.created_at = 10;
    running.updated_at = 10;
    store.insert_delegation(&running).expect("登记委托");

    let mut missing = Delegation::new("del-ghost", "codex", "找不到子会话的任务");
    missing.parent_session_id = Some(parent.id.clone());
    missing.workspace_id = Some(workspace.id.clone());
    missing.agent_name = "Codex CLI".to_string();
    missing.child_session_id = Some("missing-child".to_string());
    missing.status = "failed".to_string();
    missing.message = Some("子会话失败".to_string());
    missing.created_at = 20;
    missing.updated_at = 20;
    store
        .insert_delegation(&missing)
        .expect("登记缺失子会话委托");

    let parent_id = parent.id.clone();
    let workspace_id = workspace.id.clone();
    view.update(cx, |view, cx| {
        view.store = Some(store);
        view.active_workspace = Some(workspace_id.clone());
        view.active_session = Some(parent_id.clone());
        view.reload(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let bar = cx
        .debug_bounds("wb-subagent-bar")
        .expect("有子委托时应渲染子智能体栏");
    let transcript = cx.debug_bounds("wb-transcript").expect("对话流");
    assert!(
        bar.bottom() <= transcript.top() + px(1.0),
        "子智能体栏应在对话流上方：bar {bar:?} transcript {transcript:?}"
    );
    assert!(
        cx.debug_bounds("wb-subagent-count").is_some(),
        "应显示数量徽标"
    );
    assert!(cx.debug_bounds("wb-subagent-row-del-1").is_some());
    assert!(cx.debug_bounds("wb-subagent-row-del-ghost").is_some());

    view.read_with(cx, |view, _| {
        let model = view.subagent_bar_model(&parent_id);
        assert_eq!(model.rows.len(), 2, "两行真实委托，不重复");
        assert_eq!(model.active_count, 1);
        assert_eq!(model.badge_text(), "1 运行中");
        let running = model
            .rows
            .iter()
            .find(|row| row.delegation_id == "del-1")
            .expect("运行中的行");
        assert_eq!(running.title, "委派子会话");
        assert_eq!(running.prompt_preview, "检查登录流程的并发问题");
        assert_eq!(running.status_label(), "运行中");
        let ghost = model
            .rows
            .iter()
            .find(|row| row.delegation_id == "del-ghost")
            .expect("失败的行");
        assert_eq!(ghost.status_label(), "失败");
        assert_eq!(model.rows[0].delegation_id, "del-1", "进行中的排前面");
    });

    // 引擎回合结束事件经现有处理器把真实委托写为终态，下一帧状态与计数即时更新。
    let child_id = child.id.clone();
    view.update(cx, |view, cx| {
        view.apply_engine_events(
            vec![EngineEvent::TurnFinished {
                session_id: child_id.clone(),
                usage: TurnUsage::default(),
                stop_reason: "end_turn".to_string(),
                duration_ms: 12,
            }],
            cx,
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    view.read_with(cx, |view, _| {
        let model = view.subagent_bar_model(&parent_id);
        assert_eq!(model.active_count, 0, "回合结束后不再计入运行中");
        assert_eq!(model.badge_text(), "2 个");
        let running = model
            .rows
            .iter()
            .find(|row| row.delegation_id == "del-1")
            .expect("已完成的行仍在");
        assert_eq!(running.status_label(), "已完成");
        let persisted = view
            .store
            .as_ref()
            .expect("内存库仍在")
            .list_delegations(&parent_id)
            .expect("读回委托")
            .into_iter()
            .find(|delegation| delegation.id == "del-1")
            .expect("持久化的委托行");
        assert_eq!(persisted.status, "done", "终态写回储存");
    });

    // 折叠：reduce_motion 下瞬切，列表行卸载但头部计数徽标保留。
    let toggle = cx.debug_bounds("wb-subagent-toggle").expect("折叠开关");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-subagent-bar").is_some(),
        "折叠后头部仍在"
    );
    assert!(
        cx.debug_bounds("wb-subagent-row-del-1").is_none(),
        "折叠后列表行卸载"
    );
    let toggle = cx.debug_bounds("wb-subagent-toggle").expect("展开开关");
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-subagent-row-del-1").is_some(),
        "展开后列表恢复"
    );

    // 点击缺失子会话：留在原会话并给出诚实提示。
    let ghost_row = cx
        .debug_bounds("wb-subagent-row-del-ghost")
        .expect("缺失子会话行");
    cx.simulate_click(ghost_row.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("wb-subagent-note").is_some(),
        "缺失子会话应显示不可用提示"
    );
    view.read_with(cx, |view, _| {
        assert_eq!(view.active_session.as_deref(), Some(parent_id.as_str()));
        let note = view.chats[&parent_id]
            .subagent_note
            .as_deref()
            .expect("诚实提示");
        assert!(note.contains("子会话不可用"), "提示文案：{note}");
    });

    // 点击真实子会话：切到子会话并清掉提示，子会话没有子委托时栏隐藏。
    let row = cx
        .debug_bounds("wb-subagent-row-del-1")
        .expect("真实子会话行");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.active_session.as_deref(), Some(child_id.as_str()));
        assert_eq!(
            view.active_workspace.as_deref(),
            Some(workspace_id.as_str()),
            "切到子会话仍留在父会话的工作区"
        );
        assert!(view.child_sessions.contains_key(&child_id));
        assert!(
            view.chats[&parent_id].subagent_note.is_none(),
            "成功揭示后清掉提示"
        );
    });
    assert!(
        cx.debug_bounds("wb-subagent-bar").is_none(),
        "子会话没有子委托时不渲染子智能体栏"
    );
}

/// 侧栏工作区行的 `+` 按钮：清掉悬停卡、展开工作区、切到新建草稿并通知壳层切回工作台路由。
#[gpui_kit::test]
fn workspace_add_button_creates_draft_clears_hover_and_activates_workbench(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let config = ConfigStore::new(dir.path().join("config"));
    let app_state = cx.update(|cx| cx.new(|_| AppState::new(config, AppConfig::default())));
    let ws_a = dir.path().join("cicada");
    let ws_b = dir.path().join("tst");
    std::fs::create_dir_all(&ws_a).expect("cicada");
    std::fs::create_dir_all(&ws_b).expect("tst");
    let activated = Rc::new(Cell::new(false));
    let activated_flag = activated.clone();
    let (view, a_id, b_id) = {
        let (view, view_cx) =
            cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));
        let (a_id, b_id) = view.update(view_cx, |view, cx| {
            view.set_on_activate(Rc::new(move |_| activated_flag.set(true)));
            let store = view.store.as_ref().expect("store");
            let a = store.add_workspace(&ws_a).expect("添加 cicada");
            let b = store.add_workspace(&ws_b).expect("添加 tst");
            view.reload(cx);
            view.collapsed.insert(a.id.clone());
            view.active_workspace = Some(b.id.clone());
            view.workspace_hover
                .update(cx, |state, _| state.hovered = Some(a.id.clone()));
            cx.notify();
            (a.id, b.id)
        });
        (view, a_id, b_id)
    };
    assert_ne!(a_id, b_id);

    let (_sidebar, sidebar_cx) =
        cx.add_window_view(|_, cx| WorkbenchSidebar::new(view.clone(), cx));
    sidebar_cx.simulate_resize(size(px(260.0), px(720.0)));
    sidebar_cx.run_until_parked();
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let row_key = leak_selector(format!("wb-workspace-{a_id}"));
    let add_key = leak_selector(format!("wb-ws-add-{a_id}"));
    let row = sidebar_cx.debug_bounds(row_key).expect("cicada 工作区行");
    sidebar_cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    sidebar_cx.run_until_parked();
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let add = sidebar_cx.debug_bounds(add_key).expect("工作区 + 按钮");
    sidebar_cx.simulate_mouse_down(add.center(), MouseButton::Left, Modifiers::default());
    sidebar_cx.run_until_parked();
    sidebar_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    assert!(activated.get(), "点 + 必须通知壳层切回工作台路由");
    view.read_with(sidebar_cx, |view, cx| {
        assert_eq!(view.active_workspace.as_deref(), Some(a_id.as_str()));
        assert!(
            view.draft_session
                .as_ref()
                .is_some_and(|draft| draft.workspace_id == a_id),
            "应为 cicada 创建未落库草稿会话"
        );
        assert!(
            !view.collapsed.contains(&a_id),
            "点 + 应顺手展开折叠的工作区"
        );
        assert!(
            view.workspace_hover.read(cx).hovered.is_none(),
            "点 + 应立即收起工作区悬停卡"
        );
        let nodes = view.store.as_ref().expect("store").list().expect("list");
        let a_node = nodes
            .iter()
            .find(|node| node.workspace.id == a_id)
            .expect("cicada");
        assert!(a_node.sessions.is_empty(), "草稿会话仍不落库");
    });
}

#[gpui_kit::test]
fn docked_context_panel_handle_resizes_width_on_drag(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().expect("临时目录");
    let repo = dir.path().join("demo");
    std::fs::create_dir_all(&repo).expect("创建仓库目录");
    let store = ConfigStore::new(dir.path().join("config"));
    let mut app_state_opt = None;
    let (view, cx) = cx.add_window_view(|window, cx| {
        let app_state = cx.new(|_| AppState::new(store.clone(), AppConfig::default()));
        app_state_opt = Some(app_state.clone());
        let mut view = WorkbenchView::new(app_state, None, window, cx);
        view.add_workspace_dir(repo, cx);
        if let Some(workspace_id) = view.active_workspace.clone() {
            view.create_session(&workspace_id, cx);
        }
        view.open_context_tab(ContextTab::Files, cx);
        view
    });
    let app_state = app_state_opt.expect("app_state");
    cx.simulate_resize(size(px(1200.), px(720.)));
    cx.run_until_parked();
    // 等开合动效走完，确保停靠把手已挂载。
    std::thread::sleep(std::time::Duration::from_millis(460));
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let handle = cx
        .debug_bounds("wb-context-handle")
        .expect("wb-context-handle");
    assert_eq!(handle.size.width, px(9.), "停靠右栏拖拽热区应为 9px");

    let start = handle.center();
    let initial_width = app_state.read_with(cx, |s, _| s.workbench().context_panel_width);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    // 复现原 bug：在 mouse_down 与拖拽超过阈值之间发生一次重绘，origin 不能被清掉。
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    // 第一步移动跨过 GPUI DRAG_THRESHOLD 并激活拖拽，第二步触发 DragMoveEvent 改宽。
    cx.simulate_mouse_move(
        point(start.x - px(10.), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(start.x - px(100.), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(start.x - px(100.), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    let updated_width = app_state.read_with(cx, |s, _| s.workbench().context_panel_width);
    assert!(
        (updated_width - (initial_width + 100.0)).abs() <= 1.0,
        "向左拖拽 100px 后右栏宽度应增加约 100px：起始 {initial_width} -> 实际 {updated_width}"
    );
    view.read_with(cx, |view, _| {
        assert!(
            view.context_panel_drag_origin.is_none(),
            "松手后应清理拖拽起点"
        );
    });
}

#[gpui_kit::test]
fn right_drawers_mutually_exclude_and_persist(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let Ok(dir) = tempfile::tempdir() else {
        panic!("创建临时目录失败");
    };
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let app_state_check = app_state.clone();
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));

    // 先打开停靠态上下文面板（Files），再打开 Harness 应关闭停靠面板并同步持久化。
    view.update(cx, |view, cx| {
        view.open_context_tab(ContextTab::Files, cx);
        assert!(view.context_panel_open);
        view.toggle_harness_panel(cx);
    });
    view.read_with(cx, |view, _| {
        assert!(view.harness_open);
        assert!(!view.context_panel_open);
    });
    app_state_check.read_with(cx, |state, _| {
        assert!(state.workbench().harness_panel_open);
        assert!(!state.workbench().context_panel_open);
    });

    // 切换到导入面板时应关闭 Harness 并持久化。
    view.update(cx, |view, cx| {
        view.import_open = true;
        view.close_other_right_drawers(super::RightDrawer::Import, cx);
    });
    view.read_with(cx, |view, _| {
        assert!(view.import_open);
        assert!(!view.harness_open);
    });
    app_state_check.read_with(cx, |state, _| {
        assert!(!state.workbench().harness_panel_open);
    });

    // 切换到侧聊抽屉时应关闭导入面板。
    view.update(cx, |view, cx| {
        view.side_chat_ui.open = true;
        view.side_chat_ui.history_menu_open = true;
        view.close_other_right_drawers(super::RightDrawer::SideChat, cx);
    });
    view.read_with(cx, |view, _| {
        assert!(view.side_chat_ui.open);
        assert!(view.side_chat_ui.history_menu_open);
        assert!(!view.import_open);
    });

    // 切回停靠态上下文面板时应关闭侧聊抽屉与历史菜单。
    view.update(cx, |view, cx| {
        view.open_context_tab(ContextTab::Files, cx);
        view.close_other_right_drawers(super::RightDrawer::ContextPanel, cx);
    });
    view.read_with(cx, |view, _| {
        assert!(view.context_panel_open);
        assert!(!view.side_chat_ui.open);
        assert!(!view.side_chat_ui.history_menu_open);
    });
    app_state_check.read_with(cx, |state, _| {
        assert!(state.workbench().context_panel_open);
    });
}

#[gpui_kit::test]
fn floating_board_is_not_closed_by_other_right_drawers(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let Ok(dir) = tempfile::tempdir() else {
        panic!("创建临时目录失败");
    };
    let app_state = cx.update(|cx| {
        cx.new(|_| AppState::new(blocked_config_store(dir.path()), AppConfig::default()))
    });
    let (view, cx) =
        cx.add_window_view(|window, cx| WorkbenchView::new(app_state, None, window, cx));

    view.update(cx, |view, cx| {
        view.open_context_tab(ContextTab::Board, cx);
        view.toggle_harness_panel(cx);
    });
    view.read_with(cx, |view, _| {
        assert!(view.harness_open);
        assert!(
            view.context_panel_open && view.context_panel.tab == ContextTab::Board,
            "悬浮看板不参与停靠抽屉互斥，打开 Harness 时应保持打开"
        );
    });
}
