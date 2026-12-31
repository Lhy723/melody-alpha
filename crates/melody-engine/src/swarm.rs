//! Swarm 多代理协同引擎：只读磁盘观测（Antigravity）、SQLite 持久化与委派桥接。
//!
//! 严格遵循 Kettu `agy-swarm.ts` 的安全边界：对 `~/.gemini/.../.system_generated/swarm/`
//! 永远只读，绝不写入；当磁盘目录不存在时，依次回退到 SQLite `SwarmRepo` 与
//! Melody 既有的 `DelegationRepo` 子会话委派表，保证数据 100% 真实、零伪造。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use agents_db::{now_ms, Db, Delegation, SwarmBoardRow, SwarmMemberRow, SwarmPostRow, SwarmRepo};
use melody_core::{
    collect_swarm_channels, derive_swarm_overview, derive_swarm_status, infer_swarm_member_role,
    infer_swarm_post_kind, parse_swarm_mentions, parse_swarm_refs, SwarmExplicitOverview,
    SwarmMember, SwarmMemberRole, SwarmMemberState, SwarmPost, SwarmPostKind, SwarmSnapshot,
    SwarmSource, SwarmStatus, SwarmWorkspaceMode, DEFAULT_SWARM_CHANNEL,
};

/// 校验外部会话 / 目录 id 是否安全（拒绝路径分隔符与 `..`）。
pub fn is_safe_swarm_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !id.contains("..")
}

/// 定位 Antigravity 只读 Swarm 目录：`<home>/.gemini/<app_data_dir>/brain/<coordinator_id>/.system_generated/swarm`。
pub fn agy_swarm_dir(coordinator_id: &str, home: &Path, app_data_dir: &str) -> Option<PathBuf> {
    if !is_safe_swarm_id(coordinator_id) || !is_safe_swarm_id(app_data_dir) {
        return None;
    }
    Some(
        home.join(".gemini")
            .join(app_data_dir)
            .join("brain")
            .join(coordinator_id)
            .join(".system_generated")
            .join("swarm"),
    )
}

/// 只读读取磁盘上的 Antigravity Swarm 快照（目录不存在或损坏时返回 `None`）。
pub fn read_agy_swarm_snapshot(
    coordinator_session_id: &str,
    external_coordinator_id: &str,
    home: &Path,
    app_data_dir: &str,
) -> Option<SwarmSnapshot> {
    let dir = agy_swarm_dir(external_coordinator_id, home, app_data_dir)?;
    let members_path = dir.join("members.json");
    let raw_members = std::fs::read_to_string(&members_path).ok()?;
    let members_val: serde_json::Value = serde_json::from_str(&raw_members).ok()?;
    let members = parse_disk_members(&members_val);
    if members.is_empty() {
        return None;
    }

    let board_path = dir.join("board.jsonl");
    let posts = std::fs::read_to_string(&board_path)
        .ok()
        .map(|raw| parse_disk_posts(&raw))
        .unwrap_or_default();

    let explicit = ["plan.json", "overview.json", "pane.json"]
        .iter()
        .find_map(|name| {
            let raw = std::fs::read_to_string(dir.join(name)).ok()?;
            serde_json::from_str::<SwarmExplicitOverview>(&raw).ok()
        });

    let title = members_val
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            explicit
                .as_ref()
                .and_then(|e| e.goal.as_ref())
                .and_then(|g| g.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("Swarm 协作")
        .to_string();

    let created_at = members_val
        .get("created_at")
        .or_else(|| members_val.get("createdAt"))
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let overview = derive_swarm_overview(&members, &posts, explicit.as_ref());
    let status = derive_swarm_status(&members, &overview, posts.len());
    let channels = collect_swarm_channels(&members, &posts);

    Some(SwarmSnapshot {
        swarm_id: coordinator_session_id.to_string(),
        title,
        status,
        created_at,
        source: SwarmSource::Disk,
        members,
        posts,
        channels,
        overview,
    })
}

fn parse_disk_members(root: &serde_json::Value) -> Vec<SwarmMember> {
    let entries: Vec<&serde_json::Value> = if let Some(arr) = root.as_array() {
        arr.iter().collect()
    } else if let Some(arr) = root.get("members").and_then(|v| v.as_array()) {
        arr.iter().collect()
    } else if let Some(map) = root.get("members").and_then(|v| v.as_object()) {
        map.values().collect()
    } else {
        return Vec::new();
    };
    let mut members = Vec::new();
    for item in entries {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let conv_id = obj
            .get("conversation_id")
            .or_else(|| obj.get("conversationId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let role = infer_swarm_member_role(name, obj.get("role").and_then(|v| v.as_str()));
        let state = obj
            .get("state")
            .or_else(|| obj.get("status"))
            .and_then(|v| v.as_str())
            .map(SwarmMemberState::from_db)
            .unwrap_or(SwarmMemberState::Waiting);
        let workspace_mode = obj
            .get("workspace_mode")
            .or_else(|| obj.get("workspaceMode"))
            .and_then(|v| v.as_str())
            .map(SwarmWorkspaceMode::normalize)
            .unwrap_or_default();
        let channels = obj
            .get("channels")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![DEFAULT_SWARM_CHANNEL.to_string()]);
        members.push(SwarmMember {
            name: name.to_string(),
            conversation_id: conv_id,
            session_id: obj
                .get("session_id")
                .or_else(|| obj.get("sessionId"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            role,
            state,
            quota_paused: obj
                .get("quota_paused")
                .or_else(|| obj.get("quotaPaused"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            model: obj
                .get("model")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            workspace_mode,
            channels,
            last_read_seq: obj
                .get("last_read_seq")
                .or_else(|| obj.get("lastReadSeq"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            last_post_seq: obj
                .get("last_post_seq")
                .or_else(|| obj.get("lastPostSeq"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            summary: obj
                .get("summary")
                .or_else(|| obj.get("brief"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
        });
    }
    members.sort_by_key(|m| usize::from(m.role != SwarmMemberRole::Coordinator));
    members
}

fn parse_disk_posts(raw: &str) -> Vec<SwarmPost> {
    let mut posts = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        let seq = obj
            .get("seq")
            .and_then(|v| v.as_i64())
            .filter(|s| *s > 0)
            .unwrap_or((idx + 1) as i64);
        let agent = obj
            .get("agent")
            .or_else(|| obj.get("from"))
            .and_then(|v| v.as_str())
            .unwrap_or("coordinator")
            .to_string();
        let text = obj
            .get("text")
            .or_else(|| obj.get("body"))
            .or_else(|| obj.get("content"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let time = obj
            .get("time")
            .or_else(|| obj.get("timestamp"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let channel = obj
            .get("channel")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SWARM_CHANNEL)
            .to_string();
        let kind = infer_swarm_post_kind(&text, obj.get("kind").and_then(|v| v.as_str()));
        let mentions = parse_swarm_mentions(&text);
        let refs = parse_swarm_refs(&text);
        posts.push(SwarmPost {
            seq,
            agent,
            text,
            time,
            kind,
            channel,
            mentions,
            refs,
        });
    }
    posts.sort_by_key(|p| p.seq);
    posts
}

/// 将 Melody 既有的 SQLite `Delegation` 子会话委派记录桥接为只读 `SwarmSnapshot`。
pub fn snapshot_from_delegations(
    session_id: &str,
    title: &str,
    delegations: &[Delegation],
) -> Option<SwarmSnapshot> {
    if delegations.is_empty() {
        return None;
    }
    let mut members = vec![SwarmMember {
        name: "coordinator".to_string(),
        conversation_id: session_id.to_string(),
        session_id: Some(session_id.to_string()),
        role: SwarmMemberRole::Coordinator,
        state: SwarmMemberState::Waiting,
        quota_paused: false,
        model: None,
        workspace_mode: SwarmWorkspaceMode::Inherit,
        channels: vec![DEFAULT_SWARM_CHANNEL.to_string()],
        last_read_seq: 0,
        last_post_seq: 0,
        summary: Some(title.to_string()),
    }];
    let mut posts = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    seen_names.insert("coordinator".to_string());
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    let mut seq = 1_i64;

    for d in delegations {
        let base = if d.agent_name.trim().is_empty() {
            d.target_agent.trim()
        } else {
            d.agent_name.trim()
        };
        let sanitized: String = base
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let slug = sanitized.trim_matches('-');
        let slug = if slug.is_empty() { "worker" } else { slug };
        let count = name_counts.entry(slug.to_string()).or_default();
        *count += 1;
        let mut name = if *count == 1 {
            slug.to_string()
        } else {
            format!("{slug}-{count}")
        };
        while !seen_names.insert(name.clone()) {
            *count += 1;
            name = format!("{slug}-{count}");
        }
        let state = match d.status.as_str() {
            "running" | "queued" | "pending" => SwarmMemberState::Working,
            "done" | "completed" => SwarmMemberState::Waiting,
            "cancelled" | "failed" | "interrupted" => SwarmMemberState::Stopped,
            _ => SwarmMemberState::Waiting,
        };
        let brief_seq = seq;
        seq += 1;
        posts.push(SwarmPost {
            seq: brief_seq,
            agent: "coordinator".to_string(),
            text: format!("@{name} {}", d.prompt),
            time: format_epoch_ms(d.created_at),
            kind: SwarmPostKind::Brief,
            channel: DEFAULT_SWARM_CHANNEL.to_string(),
            mentions: vec![name.clone()],
            refs: Vec::new(),
        });
        let mut last_post_seq = 0_i64;
        if let Some(summary) = d.result_summary.as_deref().filter(|s| !s.trim().is_empty()) {
            let pseq = seq;
            seq += 1;
            last_post_seq = pseq;
            posts.push(SwarmPost {
                seq: pseq,
                agent: name.clone(),
                text: format!("{summary} [done]"),
                time: format_epoch_ms(d.updated_at),
                kind: SwarmPostKind::Done,
                channel: DEFAULT_SWARM_CHANNEL.to_string(),
                mentions: vec!["coordinator".to_string()],
                refs: vec![brief_seq],
            });
        } else if let Some(err) = d.error.as_deref().filter(|s| !s.trim().is_empty()) {
            let pseq = seq;
            seq += 1;
            last_post_seq = pseq;
            posts.push(SwarmPost {
                seq: pseq,
                agent: name.clone(),
                text: format!("{err} [stall]"),
                time: format_epoch_ms(d.updated_at),
                kind: SwarmPostKind::Stall,
                channel: DEFAULT_SWARM_CHANNEL.to_string(),
                mentions: vec!["coordinator".to_string()],
                refs: vec![brief_seq],
            });
        } else if let Some(msg) = d.message.as_deref().filter(|s| !s.trim().is_empty()) {
            let pseq = seq;
            seq += 1;
            last_post_seq = pseq;
            posts.push(SwarmPost {
                seq: pseq,
                agent: name.clone(),
                text: msg.to_string(),
                time: format_epoch_ms(d.updated_at),
                kind: infer_swarm_post_kind(msg, None),
                channel: DEFAULT_SWARM_CHANNEL.to_string(),
                mentions: parse_swarm_mentions(msg),
                refs: parse_swarm_refs(msg),
            });
        }
        members.push(SwarmMember {
            name,
            conversation_id: d.child_session_id.clone().unwrap_or_else(|| d.id.clone()),
            session_id: d.child_session_id.clone(),
            role: SwarmMemberRole::Worker,
            state,
            quota_paused: false,
            model: None,
            workspace_mode: SwarmWorkspaceMode::Inherit,
            channels: vec![DEFAULT_SWARM_CHANNEL.to_string()],
            last_read_seq: brief_seq,
            last_post_seq,
            summary: Some(truncate_summary(&d.prompt, 80)),
        });
    }
    let overview = derive_swarm_overview(&members, &posts, None);
    let status = derive_swarm_status(&members, &overview, posts.len());
    let channels = collect_swarm_channels(&members, &posts);
    Some(SwarmSnapshot {
        swarm_id: session_id.to_string(),
        title: if title.trim().is_empty() {
            "Swarm 协作".to_string()
        } else {
            title.to_string()
        },
        status,
        created_at: delegations.first().map(|d| format_epoch_ms(d.created_at)),
        source: SwarmSource::Local,
        members,
        posts,
        channels,
        overview,
    })
}

fn truncate_summary(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() <= max_chars {
        collapsed
    } else {
        let prefix: String = chars[..max_chars].iter().collect();
        format!("{}…", prefix.trim_end())
    }
}

fn format_epoch_ms(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let secs = ms / 1000;
    let rem = secs.rem_euclid(86_400);
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    format!("{h:02}:{m:02}")
}

/// 从 SQLite `SwarmRepo` 读取指定会话的完整快照。
pub fn load_swarm_from_db(db: &Db, session_id: &str) -> Option<SwarmSnapshot> {
    let repo = SwarmRepo::new(db.clone());
    let board = repo.board_for_session(session_id).ok()??;
    let member_rows = repo.list_members(&board.swarm_id).ok()?;
    let post_rows = repo.list_posts(&board.swarm_id).ok()?;
    let members: Vec<SwarmMember> = member_rows
        .into_iter()
        .map(|row| SwarmMember {
            name: row.name,
            conversation_id: row.conversation_id,
            session_id: row.session_id,
            role: SwarmMemberRole::from_db(&row.role),
            state: SwarmMemberState::from_db(&row.state),
            quota_paused: row.quota_paused,
            model: row.model,
            workspace_mode: SwarmWorkspaceMode::normalize(&row.workspace_mode),
            channels: serde_json::from_str::<Vec<String>>(&row.channels_json)
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec![DEFAULT_SWARM_CHANNEL.to_string()]),
            last_read_seq: row.last_read_seq,
            last_post_seq: row.last_post_seq,
            summary: row.summary,
        })
        .collect();
    let posts: Vec<SwarmPost> = post_rows
        .into_iter()
        .map(|row| SwarmPost {
            seq: row.seq,
            agent: row.agent,
            text: row.text,
            time: row.time,
            kind: SwarmPostKind::from_db(&row.kind),
            channel: row.channel,
            mentions: serde_json::from_str(&row.mentions_json).unwrap_or_default(),
            refs: serde_json::from_str(&row.refs_json).unwrap_or_default(),
        })
        .collect();
    let explicit = board.goal.map(|g| SwarmExplicitOverview {
        goal: Some(serde_json::Value::String(g)),
        ..SwarmExplicitOverview::default()
    });
    let overview = derive_swarm_overview(&members, &posts, explicit.as_ref());
    let status = derive_swarm_status(&members, &overview, posts.len());
    let channels = collect_swarm_channels(&members, &posts);
    Some(SwarmSnapshot {
        swarm_id: board.swarm_id,
        title: board.title,
        status,
        created_at: Some(board.created_at),
        source: SwarmSource::from_db(&board.source),
        members,
        posts,
        channels,
        overview,
    })
}

/// 将 `SwarmSnapshot` 原子同步进 SQLite `SwarmRepo`。
pub fn persist_swarm_snapshot(db: &Db, coordinator_session_id: &str, snap: &SwarmSnapshot) {
    let repo = SwarmRepo::new(db.clone());
    let board = SwarmBoardRow {
        swarm_id: snap.swarm_id.clone(),
        coordinator_session_id: coordinator_session_id.to_string(),
        title: snap.title.clone(),
        status: snap.status.as_str().to_string(),
        source: snap.source.as_str().to_string(),
        goal: snap.overview.goal.clone(),
        created_at: snap
            .created_at
            .clone()
            .unwrap_or_else(|| format_epoch_ms(now_ms())),
        updated_at: now_ms(),
    };
    let members: Vec<SwarmMemberRow> = snap
        .members
        .iter()
        .map(|m| SwarmMemberRow {
            swarm_id: snap.swarm_id.clone(),
            name: m.name.clone(),
            conversation_id: m.conversation_id.clone(),
            session_id: m.session_id.clone(),
            role: m.role.as_str().to_string(),
            state: m.state.as_str().to_string(),
            quota_paused: m.quota_paused,
            model: m.model.clone(),
            workspace_mode: m.workspace_mode.as_str().to_string(),
            channels_json: serde_json::to_string(&m.channels)
                .unwrap_or_else(|_| "[\"general\"]".to_string()),
            last_read_seq: m.last_read_seq,
            last_post_seq: m.last_post_seq,
            summary: m.summary.clone(),
        })
        .collect();
    let posts: Vec<SwarmPostRow> = snap
        .posts
        .iter()
        .map(|p| SwarmPostRow {
            swarm_id: snap.swarm_id.clone(),
            seq: p.seq,
            agent: p.agent.clone(),
            text: p.text.clone(),
            time: p.time.clone(),
            kind: p.kind.as_str().to_string(),
            channel: p.channel.clone(),
            mentions_json: serde_json::to_string(&p.mentions).unwrap_or_else(|_| "[]".to_string()),
            refs_json: serde_json::to_string(&p.refs).unwrap_or_else(|_| "[]".to_string()),
        })
        .collect();
    let _ = repo.replace_snapshot(&board, &members, &posts);
}

/// 向本地消息板追加一条帖子并返回更新后的完整快照。
pub fn append_local_swarm_post(
    db: &Db,
    session_id: &str,
    agent: &str,
    text: &str,
    channel: &str,
    explicit_kind: Option<&str>,
) -> Result<SwarmSnapshot, String> {
    let repo = SwarmRepo::new(db.clone());
    let board = repo
        .board_for_session(session_id)
        .map_err(|e| format!("读取消息板失败：{e}"))?;
    let swarm_id = if let Some(b) = board {
        b.swarm_id
    } else {
        let now = now_ms();
        repo.upsert_board(&SwarmBoardRow {
            swarm_id: session_id.to_string(),
            coordinator_session_id: session_id.to_string(),
            title: "Swarm 协作".to_string(),
            status: SwarmStatus::Active.as_str().to_string(),
            source: SwarmSource::Local.as_str().to_string(),
            goal: None,
            created_at: format_epoch_ms(now),
            updated_at: now,
        })
        .map_err(|e| format!("创建消息板失败：{e}"))?;
        repo.upsert_member(&SwarmMemberRow {
            swarm_id: session_id.to_string(),
            name: "coordinator".to_string(),
            conversation_id: session_id.to_string(),
            session_id: Some(session_id.to_string()),
            role: SwarmMemberRole::Coordinator.as_str().to_string(),
            state: SwarmMemberState::Waiting.as_str().to_string(),
            quota_paused: false,
            model: None,
            workspace_mode: SwarmWorkspaceMode::Inherit.as_str().to_string(),
            channels_json: "[\"general\"]".to_string(),
            last_read_seq: 0,
            last_post_seq: 0,
            summary: None,
        })
        .map_err(|e| format!("登记协调者失败：{e}"))?;
        session_id.to_string()
    };
    let clean_channel = if channel.trim().is_empty() {
        DEFAULT_SWARM_CHANNEL
    } else {
        channel.trim()
    };
    let kind = infer_swarm_post_kind(text, explicit_kind);
    let mentions = parse_swarm_mentions(text);
    let refs = parse_swarm_refs(text);
    repo.append_post(SwarmPostRow {
        swarm_id: swarm_id.clone(),
        seq: 0,
        agent: agent.to_string(),
        text: text.to_string(),
        time: format_epoch_ms(now_ms()),
        kind: kind.as_str().to_string(),
        channel: clean_channel.to_string(),
        mentions_json: serde_json::to_string(&mentions).unwrap_or_else(|_| "[]".to_string()),
        refs_json: serde_json::to_string(&refs).unwrap_or_else(|_| "[]".to_string()),
    })
    .map_err(|e| format!("写入帖子失败：{e}"))?;

    load_swarm_from_db(db, session_id).ok_or_else(|| "重新读取 Swarm 快照失败".to_string())
}

/// 解析某个会话的 Swarm 快照（优先 Antigravity 磁盘只读观测，再 SQLite，最后委派桥接）。
pub fn resolve_swarm_snapshot(
    db: &Db,
    session_id: &str,
    external_session_id: Option<&str>,
    title: &str,
) -> Option<SwarmSnapshot> {
    if let Some((snap, _)) = resolve_disk_swarm(session_id, external_session_id) {
        persist_swarm_snapshot(db, session_id, &snap);
        return Some(snap);
    }
    if let Some(snap) = load_swarm_from_db(db, session_id) {
        return Some(snap);
    }
    let delegations = agents_db::DelegationRepo::new(db.clone())
        .list_by_parent(session_id, 0, 100)
        .ok()
        .unwrap_or_default();
    snapshot_from_delegations(session_id, title, &delegations)
}

/// 定位并读取磁盘 Swarm 快照及其 `(home, app_data_dir, external_id)` 三元组。
pub fn resolve_disk_swarm(
    session_id: &str,
    external_session_id: Option<&str>,
) -> Option<(SwarmSnapshot, (PathBuf, String, String))> {
    let ext = external_session_id.filter(|s| is_safe_swarm_id(s))?;
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    for app_dir in ["antigravity-cli", "antigravity"] {
        if let Some(snap) = read_agy_swarm_snapshot(session_id, ext, &home, app_dir) {
            return Some((snap, (home, app_dir.to_string(), ext.to_string())));
        }
    }
    None
}

/// 默认文件系统变更防抖窗口（毫秒，对齐 Kettu `agy-swarm.ts`）。
pub const DEFAULT_SWARM_DEBOUNCE_MS: u64 = 200;
/// 默认轮询兜底间隔（毫秒，对齐 Kettu `agy-swarm.ts`）。
pub const DEFAULT_SWARM_POLL_MS: u64 = 1_000;

/// 为磁盘 Swarm 目录启动只读 `notify` 文件监听任务（200ms 防抖 + 1s 轮询兜底）。
///
/// 返回的 `oneshot::Sender<()>` 在发送或 drop 时会自动终止监听与 watcher。
pub fn spawn_swarm_watcher(
    db: Db,
    session_id: String,
    external_id: String,
    home: PathBuf,
    app_data_dir: String,
    initial_snapshot: Option<&SwarmSnapshot>,
    events: tokio::sync::mpsc::UnboundedSender<crate::types::EngineEvent>,
) -> Option<tokio::sync::oneshot::Sender<()>> {
    use notify::{RecursiveMode, Watcher as _};
    let dir = agy_swarm_dir(&external_id, &home, &app_data_dir)?;
    if !dir.is_dir() {
        return None;
    }
    let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel();
    let (fs_tx, mut fs_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut last_sig = initial_snapshot.and_then(|s| serde_json::to_string(s).ok());

    tokio::spawn(async move {
        let watcher = notify::recommended_watcher(move |res: Result<notify::Event, _>| {
            if res.is_ok() {
                let _ = fs_tx.send(());
            }
        })
        .ok()
        .and_then(|mut w| {
            w.watch(&dir, RecursiveMode::NonRecursive).ok()?;
            Some(w)
        });
        // Hold watcher alive until this task exits.
        let _watcher = watcher;

        let debounce = std::time::Duration::from_millis(DEFAULT_SWARM_DEBOUNCE_MS);
        let mut poll =
            tokio::time::interval(std::time::Duration::from_millis(DEFAULT_SWARM_POLL_MS));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            let triggered = tokio::select! {
                _ = &mut cancel_rx => break,
                msg = fs_rx.recv() => {
                    if msg.is_none() {
                        break;
                    }
                    // 防抖合并短时间内的连续写入。
                    tokio::time::sleep(debounce).await;
                    while fs_rx.try_recv().is_ok() {}
                    true
                }
                _ = poll.tick() => true,
            };
            if !triggered {
                continue;
            }
            let sid = session_id.clone();
            let ext = external_id.clone();
            let h = home.clone();
            let app = app_data_dir.clone();
            let read_res =
                tokio::task::spawn_blocking(move || read_agy_swarm_snapshot(&sid, &ext, &h, &app))
                    .await;
            let Ok(Some(snap)) = read_res else {
                continue;
            };
            let sig = serde_json::to_string(&snap).ok();
            if sig.is_some() && sig == last_sig {
                continue;
            }
            last_sig = sig;
            let db_bg = db.clone();
            let sid_bg = session_id.clone();
            let snap_bg = snap.clone();
            let _ = tokio::task::spawn_blocking(move || {
                persist_swarm_snapshot(&db_bg, &sid_bg, &snap_bg);
            })
            .await;
            if events
                .send(crate::types::EngineEvent::SwarmSnapshot {
                    session_id: session_id.clone(),
                    snapshot: Some(snap),
                })
                .is_err()
            {
                break;
            }
        }
    });

    Some(cancel_tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_agy_swarm_disk_directory_read_only() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let swarm_dir = dir
            .path()
            .join(".gemini/antigravity-cli/brain/coord-1/.system_generated/swarm");
        std::fs::create_dir_all(&swarm_dir)?;
        std::fs::write(
            swarm_dir.join("members.json"),
            r#"{"title":"Disk Test","members":[{"name":"coordinator","role":"coordinator","state":"waiting"},{"name":"worker-1","role":"worker","state":"working","summary":"fix ui"}]}"#,
        )?;
        std::fs::write(
            swarm_dir.join("board.jsonl"),
            r#"{"seq":1,"agent":"coordinator","text":"@worker-1 start","time":"01:00","kind":"brief","channel":"general"}
{"seq":2,"agent":"worker-1","text":"all done #1 [done]","time":"01:05","channel":"general"}"#,
        )?;

        let snap = read_agy_swarm_snapshot("local-1", "coord-1", dir.path(), "antigravity-cli")
            .ok_or("snapshot missing")?;
        assert_eq!(snap.source, SwarmSource::Disk);
        assert_eq!(snap.title, "Disk Test");
        assert_eq!(snap.members.len(), 2);
        assert_eq!(snap.posts.len(), 2);
        assert_eq!(snap.posts[1].kind, SwarmPostKind::Done);
        assert_eq!(snap.posts[1].refs, vec![1]);
        Ok(())
    }

    #[tokio::test]
    async fn watcher_pushes_updated_snapshot_when_board_changes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let swarm_dir = dir
            .path()
            .join(".gemini/antigravity-cli/brain/coord-w/.system_generated/swarm");
        std::fs::create_dir_all(&swarm_dir)?;
        std::fs::write(
            swarm_dir.join("members.json"),
            r#"{"title":"Watch Test","members":[{"name":"coordinator","role":"coordinator","state":"waiting"}]}"#,
        )?;
        std::fs::write(
            swarm_dir.join("board.jsonl"),
            r#"{"seq":1,"agent":"coordinator","text":"init","time":"01:00","kind":"brief","channel":"general"}"#,
        )?;

        let db = Db::open_in_memory()?;
        db.migrate()?;
        let ws = agents_db::Workspace::new("w", "/tmp/w");
        agents_db::WorkspaceRepo::new(db.clone()).insert(&ws)?;
        let session = agents_db::Session::new(ws.id, "claude-code", "coord-w");
        agents_db::SessionRepo::new(db.clone()).insert(&session)?;

        let initial =
            read_agy_swarm_snapshot(&session.id, "coord-w", dir.path(), "antigravity-cli");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = spawn_swarm_watcher(
            db,
            session.id.clone(),
            "coord-w".to_string(),
            dir.path().to_path_buf(),
            "antigravity-cli".to_string(),
            initial.as_ref(),
            tx,
        )
        .ok_or("watcher did not start")?;

        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        std::fs::write(
            swarm_dir.join("board.jsonl"),
            r#"{"seq":1,"agent":"coordinator","text":"init","time":"01:00","kind":"brief","channel":"general"}
{"seq":2,"agent":"coordinator","text":"updated [done]","time":"01:01","channel":"general"}"#,
        )?;

        let ev = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv())
            .await?
            .ok_or("no swarm event")?;
        let _ = cancel.send(());
        match ev {
            crate::types::EngineEvent::SwarmSnapshot {
                snapshot: Some(snap),
                ..
            } => {
                assert_eq!(snap.posts.len(), 2);
                assert_eq!(snap.posts[1].kind, SwarmPostKind::Done);
            }
            other => return Err(format!("unexpected event: {other:?}").into()),
        }
        Ok(())
    }
}
