use super::{command_matches, filter_choices, selection_text, slash_trigger};
use melody_core::NotificationSettings;

fn choice(id: &str, name: &str) -> melody_engine::SessionChoice {
    melody_engine::SessionChoice {
        id: id.to_string(),
        name: name.to_string(),
    }
}

#[test]
fn filter_choices_matches_name_or_id_case_insensitively() {
    let choices = vec![
        choice("claude-sonnet-4", "Claude Sonnet 4"),
        choice("gpt-5.1", "GPT-5.1"),
        choice("qwen3-coder", "Qwen3 Coder"),
    ];
    assert_eq!(filter_choices(&choices, "").len(), 3);
    assert_eq!(filter_choices(&choices, "   ").len(), 3);
    assert_eq!(filter_choices(&choices, "SONNET").len(), 1);
    assert_eq!(filter_choices(&choices, "gpt").len(), 1);
    // ID 里有、展示名里没有的片段也能命中。
    assert_eq!(filter_choices(&choices, "coder").len(), 1);
    assert_eq!(filter_choices(&choices, "5.1").len(), 1);
    assert!(filter_choices(&choices, "no-such-model").is_empty());
}

#[test]
fn completion_notification_gates_on_settings_and_focus() {
    let mut settings = NotificationSettings {
        enabled: true,
        notify_on_complete: false,
        silent: false,
        activate_on_click: true,
        ..Default::default()
    };
    // 完成提示关着：后台也不发。
    assert!(!super::should_notify_turn_finished(&settings, false));
    settings.notify_on_complete = true;
    assert!(super::should_notify_turn_finished(&settings, false));
    // 窗口在前台：不打扰。
    assert!(!super::should_notify_turn_finished(&settings, true));
    // 总开关关掉：前台后台都不发。
    settings.enabled = false;
    assert!(!super::should_notify_turn_finished(&settings, false));
    // 静默只影响提示音，仍然发送。
    settings.enabled = true;
    settings.silent = true;
    assert!(super::should_notify_turn_finished(&settings, false));
}

#[test]
fn selection_text_spans_rows_and_trims_trailing_space() {
    let lines = vec![
        "  hello world  ".to_string(),
        "second".to_string(),
        "third line".to_string(),
    ];
    assert_eq!(
        selection_text(&lines, (0, 2), (2, 4)),
        "hello world\nsecond\nthird"
    );
    assert_eq!(selection_text(&lines, (1, 2), (1, 10)), "cond");
    // 反向拖拽（右下 → 左上）与正向一致。
    assert_eq!(selection_text(&lines, (1, 10), (1, 2)), "cond");
}

#[test]
fn selection_drag_role_follows_anchor_and_marks_mixed_as_conversation() {
    use super::selection_quote::MessageRole;
    use super::SelectionDrag;

    let mut drag = SelectionDrag::new("s1");
    drag.note_role(MessageRole::Assistant);
    assert_eq!(drag.resolved_role(), MessageRole::Assistant, "起点即助手");
    drag.note_role(MessageRole::Assistant);
    assert_eq!(drag.resolved_role(), MessageRole::Assistant);
    drag.note_role(MessageRole::User);
    assert_eq!(
        drag.resolved_role(),
        MessageRole::Conversation,
        "跨用户与助手的选区标为中性「对话」"
    );

    let mut from_gap = SelectionDrag::new("s1");
    assert_eq!(
        from_gap.resolved_role(),
        MessageRole::Conversation,
        "没有起点消息信息时中性标注"
    );
    from_gap.note_role(MessageRole::User);
    assert_eq!(
        from_gap.resolved_role(),
        MessageRole::User,
        "从空白处起拖取进入的第一个消息块角色"
    );
}

#[test]
fn slash_trigger_only_fires_for_command_position() {
    assert_eq!(slash_trigger("/rev"), Some(("rev".to_string(), 0)));
    assert_eq!(slash_trigger("请跑 /rev"), Some(("rev".to_string(), 7)));
    assert_eq!(slash_trigger("/"), Some((String::new(), 0)));
    // 命令后已输入参数：候选收起，不再抢 Enter。
    assert_eq!(slash_trigger("/rev src/lib.rs"), None);
    assert_eq!(slash_trigger("a/rev"), None);
    assert_eq!(slash_trigger("@rev"), None);
    assert_eq!(slash_trigger("第一行\n/rev"), Some(("rev".to_string(), 10)));
}

#[test]
fn command_matches_prefers_prefix_then_contains() {
    let command = |name: &str| melody_engine::CommandView {
        name: name.to_string(),
        description: String::new(),
        input_hint: None,
    };
    let commands = vec![
        command("review"),
        command("init"),
        command("code-review"),
        command("help"),
    ];
    assert_eq!(command_matches(&commands, "").len(), 4);
    assert_eq!(
        command_matches(&commands, "REV")
            .iter()
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>(),
        vec!["review"]
    );
    // 前缀没有命中时才退到包含匹配。
    assert_eq!(
        command_matches(&commands, "view")
            .iter()
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>(),
        vec!["review", "code-review"]
    );
    assert!(command_matches(&commands, "missing").is_empty());
}
