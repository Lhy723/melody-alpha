use agents_db::{
    Db, DbResult, Session, SessionRepo, SideChatEntryRow, SideChatRepo, SwarmBoardRow,
    SwarmMemberRow, SwarmPostRow, SwarmRepo, Workspace, WorkspaceRepo,
};

fn seed_session(db: &Db) -> DbResult<Session> {
    let ws = Workspace::new("demo", "/tmp/melody-swarm-test");
    WorkspaceRepo::new(db.clone()).insert(&ws)?;
    let s = Session::new(ws.id, "claude-code", "coord");
    SessionRepo::new(db.clone()).insert(&s)?;
    Ok(s)
}

#[test]
fn swarm_board_members_and_auto_seq_posts_persist() -> DbResult<()> {
    let db = Db::open_in_memory()?;
    db.migrate()?;
    let session = seed_session(&db)?;
    let repo = SwarmRepo::new(db);

    repo.upsert_board(&SwarmBoardRow {
        swarm_id: session.id.clone(),
        coordinator_session_id: session.id.clone(),
        title: "并行重构".to_string(),
        status: "active".to_string(),
        source: "local".to_string(),
        goal: Some("拆分模块".to_string()),
        created_at: "2027-01-01T00:00:00Z".to_string(),
        updated_at: 1,
    })?;
    repo.upsert_member(&SwarmMemberRow {
        swarm_id: session.id.clone(),
        name: "worker-1".to_string(),
        conversation_id: "conv-1".to_string(),
        session_id: None,
        role: "worker".to_string(),
        state: "working".to_string(),
        quota_paused: false,
        model: None,
        workspace_mode: "share".to_string(),
        channels_json: "[\"general\"]".to_string(),
        last_read_seq: 0,
        last_post_seq: 0,
        summary: Some("重构 db".to_string()),
    })?;
    let p1 = repo.append_post(SwarmPostRow {
        swarm_id: session.id.clone(),
        seq: 0,
        agent: "worker-1".to_string(),
        text: "开始 [brief]".to_string(),
        time: "2027-01-01T00:01:00Z".to_string(),
        kind: "brief".to_string(),
        channel: "general".to_string(),
        mentions_json: "[]".to_string(),
        refs_json: "[]".to_string(),
    })?;
    let p2 = repo.append_post(SwarmPostRow {
        swarm_id: session.id.clone(),
        seq: 0,
        agent: "worker-1".to_string(),
        text: "完成 #1 [done]".to_string(),
        time: "2027-01-01T00:02:00Z".to_string(),
        kind: "done".to_string(),
        channel: "general".to_string(),
        mentions_json: "[]".to_string(),
        refs_json: "[1]".to_string(),
    })?;
    assert_eq!(p1.seq, 1);
    assert_eq!(p2.seq, 2);

    let board = repo.board_for_session(&session.id)?;
    assert_eq!(board.as_ref().map(|b| b.title.as_str()), Some("并行重构"));
    let members = repo.list_members(&session.id)?;
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].last_post_seq, 2);
    assert_eq!(repo.list_posts(&session.id)?.len(), 2);
    Ok(())
}

#[test]
fn side_chat_recovers_answering_and_caps_history() -> DbResult<()> {
    let db = Db::open_in_memory()?;
    db.migrate()?;
    let session = seed_session(&db)?;
    let repo = SideChatRepo::new(db);

    repo.set_answer_agent(&session.id, Some("claude-code"))?;
    assert_eq!(
        repo.answer_agent(&session.id)?.as_deref(),
        Some("claude-code")
    );

    for i in 0..55_i64 {
        repo.upsert_entry(&SideChatEntryRow {
            id: format!("sc-{i}"),
            session_id: session.id.clone(),
            question: format!("Q{i}"),
            quote: None,
            agent_id: "claude-code".to_string(),
            model: None,
            answered_model: None,
            effort: None,
            route: "hidden".to_string(),
            status: if i == 54 {
                "answering".to_string()
            } else {
                "answered".to_string()
            },
            answer: format!("A{i}"),
            steps_json: "[]".to_string(),
            steers_json: "[]".to_string(),
            saw_json: None,
            error: None,
            asked_at: i + 1,
            answered_at: None,
        })?;
    }

    let entries = repo.list_entries(&session.id)?;
    assert_eq!(entries.len(), 50);
    assert_eq!(entries[0].id, "sc-5");

    let recovered = repo.recover_interrupted()?;
    assert_eq!(recovered, 1);
    let entries = repo.list_entries(&session.id)?;
    assert_eq!(entries[49].status, "stopped");
    Ok(())
}
