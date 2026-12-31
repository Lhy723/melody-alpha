//! 终态 Schema 与迁移。
//!
//! # 迁移模型
//!
//! `schema_migrations(version, applied_at)` 是唯一真源：`migrate()` 在一个事务里
//! 依次应用「版本号大于已应用最大值」的脚本，每条脚本与它的版本行同事务提交。
//! 因此：
//!
//! - **幂等**：重复调用只会看到「已应用 = 最新」，一行 DDL 都不会再跑；
//! - **原子**：任何一条脚本中途失败都会整批回滚，不会留下半个 Schema；
//! - **可前进**：以后加表/加列只需在 [`MIGRATIONS`] 末尾追加一条，老库自动补齐。
//!
//! DDL 仍然全部写 `IF NOT EXISTS`：迁移版本行是权威，但万一有人手工删了
//! `schema_migrations` 里的行（或从旧备份恢复出半成品库），重跑脚本不至于直接炸。
//!
//! # FTS5 设计裁决（与 docs/04 的差异）
//!
//! `docs/04` 写的是 `content=''` 的 contentless 表。实测（SQLite 3.54，
//! 即便打开 `contentless_delete=1`）：行能写、`MATCH` 能命中，但 `snippet()`
//! **恒返回空串** —— contentless 表不保存原文，摘要函数没有文本可切。
//! 搜索结果没有高亮摘要等于不可用，所以这里改成**独立的、存储内容的 FTS5 表**
//! 加触发器同步：
//!
//! - 表里同时存 `message_id` / `session_id` / `created_at`（UNINDEXED，只做投影，
//!   不参与匹配），因此检索一条 SQL 就能直接拼出 [`crate::SearchHit`]；
//! - `content` 与 `title` 存的是 [`crate::cjk_split`] 之后的形态（每个汉字一个
//!   token），原文仍从 `messages.content_md` / `sessions.title` 读；
//! - `rowid` 刻意与 `messages.rowid` 对齐：删除/更新时按 rowid 命中，不必扫全表；
//! - 触发器覆盖五条路径：消息增、消息改、消息删、**会话改名**（title 冗余在 FTS
//!   里，改名必须整会话重建，否则搜到旧标题）、**会话删除兜底**（不依赖「外键级联
//!   会不会触发子表触发器」这种实现细节 —— 实测会触发，但多一条显式清理更稳）。

use rusqlite::params;

use crate::error::DbError;
use crate::util::now_ms;
use crate::Db;

// `lib.rs` 不在本次任务允许改动的文件范围内，工作台通过 `agents_db::schema`
// 路径取用排队消息仓储（与表定义同处一个公开模块，避免新开导出入口）。
pub use crate::repo::{QueuedPromptDraft, QueuedPromptRepo, QueuedPromptRow};

/// 一条迁移脚本。
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// 版本号（从 1 开始，只增不减）。
    pub version: i64,
    /// 该版本要执行的 SQL（可含多条语句）。
    pub sql: &'static str,
}

/// 全部业务表（含 FTS5 虚拟表），顺序与 `docs/04` 的表格一致。
pub const BUSINESS_TABLES: [&str; 22] = [
    "workspaces",
    "sessions",
    "messages",
    "messages_fts",
    "tags",
    "session_tags",
    "todos",
    "automations",
    "automation_runs",
    "token_usage",
    "custom_agents",
    "skills",
    "mcp_servers",
    "repo_connections",
    "sync_configs",
    "delegations",
    "queued_prompts",
    "swarm_boards",
    "swarm_members",
    "swarm_posts",
    "side_chat_settings",
    "side_chat_entries",
];

/// 迁移 1：13 张关系表与全部索引。
const MIGRATION_V1: &str = r#"
-- 工作区：root_path 全局唯一（同一目录不允许注册两次）。
CREATE TABLE IF NOT EXISTS workspaces (
    id            TEXT PRIMARY KEY NOT NULL,
    name          TEXT NOT NULL,
    root_path     TEXT NOT NULL UNIQUE,
    default_agent TEXT,
    split_ratio   REAL,
    bottom_ratio  REAL,
    open_tabs_json TEXT,
    updated_at    INTEGER NOT NULL
);

-- 会话：Fork 出来的子会话用 parent_session_id 指向父会话。
-- 父会话删除时子会话保留（SET NULL），符合「Fork 出去的历史不该被一起删掉」。
CREATE TABLE IF NOT EXISTS sessions (
    id                TEXT PRIMARY KEY NOT NULL,
    workspace_id      TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    agent_id          TEXT NOT NULL,
    external_path     TEXT,
    title             TEXT NOT NULL DEFAULT '',
    model             TEXT,
    reasoning_effort  TEXT,
    mode              TEXT,
    parent_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    status            TEXT NOT NULL DEFAULT 'idle',
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

-- 消息：富内容列一律原始 JSON 文本，本层不解析（避免字段被静默丢掉）。
CREATE TABLE IF NOT EXISTS messages (
    id                TEXT PRIMARY KEY NOT NULL,
    session_id        TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    role              TEXT NOT NULL,
    content_md        TEXT NOT NULL DEFAULT '',
    thinking_md       TEXT,
    tool_calls_json   TEXT,
    inline_diffs_json TEXT,
    ui_render_json    TEXT,
    input_tokens      INTEGER NOT NULL DEFAULT 0,
    output_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    created_at        INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tags (
    id         TEXT PRIMARY KEY NOT NULL,
    name       TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);

-- 会话 ↔ 标签多对多；两边删除都清关联。
CREATE TABLE IF NOT EXISTS session_tags (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    tag_id     TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (session_id, tag_id)
);

-- To-do：任务关联的会话被删时保留任务本身（session_id 置空）。
CREATE TABLE IF NOT EXISTS todos (
    id                        TEXT PRIMARY KEY NOT NULL,
    workspace_id              TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    title                     TEXT NOT NULL,
    prompt                    TEXT,
    agent_id                  TEXT,
    model                     TEXT,
    source_ref                TEXT,
    worktree_path             TEXT,
    branch_name               TEXT,
    delete_worktree_on_merge  INTEGER NOT NULL DEFAULT 0,
    auto_merge                INTEGER NOT NULL DEFAULT 0,
    status                    TEXT NOT NULL DEFAULT 'queued',
    session_id                TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    created_at                INTEGER NOT NULL,
    updated_at                INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS automations (
    id            TEXT PRIMARY KEY NOT NULL,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name          TEXT NOT NULL,
    cron_expr     TEXT NOT NULL,
    composer_json TEXT,
    enabled       INTEGER NOT NULL DEFAULT 1,
    last_run_at   INTEGER,
    last_status   TEXT
);

-- token 用量：date 是「当天 00:00 UTC」的毫秒日桶，专门给 GROUP BY 用。
CREATE TABLE IF NOT EXISTS token_usage (
    id                 TEXT PRIMARY KEY NOT NULL,
    date               INTEGER NOT NULL,
    workspace_id       TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
    agent_id           TEXT,
    model              TEXT,
    session_id         TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    input_tokens       INTEGER NOT NULL DEFAULT 0,
    output_tokens      INTEGER NOT NULL DEFAULT 0,
    cache_read         INTEGER NOT NULL DEFAULT 0,
    cache_write        INTEGER NOT NULL DEFAULT 0,
    estimated_cost_usd REAL NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS custom_agents (
    id                TEXT PRIMARY KEY NOT NULL,
    name              TEXT NOT NULL,
    command           TEXT NOT NULL,
    args_json         TEXT,
    env_json          TEXT,
    distribution_json TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

-- 同一 Agent 下的 Skill / MCP Server 名字唯一：同名重复安装是数据的重复，不是新条目。
CREATE TABLE IF NOT EXISTS skills (
    id           TEXT PRIMARY KEY NOT NULL,
    agent_id     TEXT NOT NULL,
    name         TEXT NOT NULL,
    source       TEXT,
    path         TEXT,
    version      TEXT,
    enabled      INTEGER NOT NULL DEFAULT 1,
    installed_at INTEGER NOT NULL,
    UNIQUE (agent_id, name)
);

CREATE TABLE IF NOT EXISTS mcp_servers (
    id          TEXT PRIMARY KEY NOT NULL,
    agent_id    TEXT NOT NULL,
    name        TEXT NOT NULL,
    transport   TEXT NOT NULL,
    command     TEXT,
    args_json   TEXT,
    env_json    TEXT,
    url         TEXT,
    enabled     INTEGER NOT NULL DEFAULT 1,
    source      TEXT,
    UNIQUE (agent_id, name)
);

-- 仓库连接：不挂工作区外键，删工作区不级联（跨工作区复用同一仓库绑定）。
CREATE TABLE IF NOT EXISTS repo_connections (
    id         TEXT PRIMARY KEY NOT NULL,
    provider   TEXT NOT NULL,
    base_url   TEXT NOT NULL,
    token_ref  TEXT,
    owner      TEXT NOT NULL,
    repo       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (provider, base_url, owner, repo)
);

CREATE TABLE IF NOT EXISTS sync_configs (
    id            TEXT PRIMARY KEY NOT NULL,
    provider      TEXT NOT NULL,
    url           TEXT NOT NULL,
    username      TEXT,
    secret_ref    TEXT,
    last_sync_at  INTEGER,
    metadata_json TEXT,
    UNIQUE (provider, url)
);

-- 列表/过滤走索引，禁止全表加载。
CREATE INDEX IF NOT EXISTS idx_sessions_workspace_updated
    ON sessions (workspace_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_parent ON sessions (parent_session_id);
CREATE INDEX IF NOT EXISTS idx_messages_session_created ON messages (session_id, created_at);
CREATE INDEX IF NOT EXISTS idx_messages_created ON messages (created_at);
CREATE INDEX IF NOT EXISTS idx_session_tags_tag ON session_tags (tag_id);
CREATE INDEX IF NOT EXISTS idx_todos_workspace_status ON todos (workspace_id, status);
CREATE INDEX IF NOT EXISTS idx_todos_session ON todos (session_id);
CREATE INDEX IF NOT EXISTS idx_automations_enabled ON automations (enabled);
CREATE INDEX IF NOT EXISTS idx_automations_workspace ON automations (workspace_id);
CREATE INDEX IF NOT EXISTS idx_token_usage_date ON token_usage (date);
CREATE INDEX IF NOT EXISTS idx_token_usage_workspace_date ON token_usage (workspace_id, date);
CREATE INDEX IF NOT EXISTS idx_token_usage_session ON token_usage (session_id);
"#;

/// 迁移 2：`messages_fts` 与它的五个同步触发器。
///
/// `content` / `title` 存的是 CJK 逐字切分后的形态（见 [`crate::cjk_split`]），
/// 原始文本仍以 `messages` / `sessions` 为准，检索结果里的 `title` 也从表里 JOIN。
const MIGRATION_V2: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    content,
    title,
    message_id UNINDEXED,
    session_id UNINDEXED,
    created_at UNINDEXED,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS messages_fts_after_insert AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts (rowid, message_id, session_id, content, title, created_at)
    VALUES (
        new.rowid,
        new.id,
        new.session_id,
        agents_cjk_split(new.content_md),
        agents_cjk_split(COALESCE((SELECT title FROM sessions WHERE id = new.session_id), '')),
        new.created_at
    );
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_after_update
AFTER UPDATE OF content_md, session_id, created_at ON messages BEGIN
    DELETE FROM messages_fts WHERE rowid = old.rowid;
    INSERT INTO messages_fts (rowid, message_id, session_id, content, title, created_at)
    VALUES (
        new.rowid,
        new.id,
        new.session_id,
        agents_cjk_split(new.content_md),
        agents_cjk_split(COALESCE((SELECT title FROM sessions WHERE id = new.session_id), '')),
        new.created_at
    );
END;

CREATE TRIGGER IF NOT EXISTS messages_fts_after_delete AFTER DELETE ON messages BEGIN
    DELETE FROM messages_fts WHERE rowid = old.rowid;
END;

-- 标题冗余在 FTS 里，改名要整会话重建索引，否则会搜到旧标题。
CREATE TRIGGER IF NOT EXISTS sessions_title_after_update
AFTER UPDATE OF title ON sessions
WHEN old.title IS NOT new.title
BEGIN
    DELETE FROM messages_fts WHERE session_id = old.id;
    INSERT INTO messages_fts (rowid, message_id, session_id, content, title, created_at)
    SELECT
        m.rowid,
        m.id,
        m.session_id,
        agents_cjk_split(m.content_md),
        agents_cjk_split(new.title),
        m.created_at
    FROM messages m
    WHERE m.session_id = new.id;
END;

-- 会话删除：即便外键级联没有触发 messages 的删除触发器，这里也把索引清干净。
CREATE TRIGGER IF NOT EXISTS sessions_after_delete AFTER DELETE ON sessions BEGIN
    DELETE FROM messages_fts WHERE session_id = old.id;
END;
"#;

/// 迁移 3：`automation_runs`（自动化的运行历史）。
///
/// 自动化每次触发起一行：开跑时 `status = 'running'`、`finished_at` 为 NULL，
/// 结束时就地改成 `success` / `failed`。`automation_id` 不挂外键：删掉自动化
/// 之后历史应当仍然可查（用户排查「上周为什么没跑」时最需要它），因此这张表
/// 只做索引、不做级联。
const MIGRATION_V3: &str = r#"
CREATE TABLE IF NOT EXISTS automation_runs (
    id            TEXT PRIMARY KEY NOT NULL,
    automation_id TEXT NOT NULL,
    session_id    TEXT,
    started_at    INTEGER NOT NULL,
    finished_at   INTEGER,
    status        TEXT NOT NULL DEFAULT 'running',
    summary       TEXT
);

CREATE INDEX IF NOT EXISTS idx_automation_runs_automation_started
    ON automation_runs (automation_id, started_at DESC);
"#;

/// 迁移 4：`sessions.acp_session_id`（Agent 侧的会话 id）。
///
/// 这是「重启后还能续上同一个 ACP 会话」的唯一凭据：首次 `session/new`
/// 成功时写入，后续发送走 `session/load`。老库补列后为 NULL，daemon 会退回
/// 「历史摘要种子 + 新会话」，不会静默丢上下文。
const MIGRATION_V4: &str = r#"
ALTER TABLE sessions ADD COLUMN acp_session_id TEXT;
"#;

/// 迁移 5：委托持久化（`delegations`）与自动化的漏跑补跑开关。
///
/// 委托此前只活在 daemon 的内存表里，重启就丢 —— 用户看不到「昨天派出去的那个
/// 任务后来怎么了」。这里落一张真表：
///
/// - `parent_session_id` 是发起委托的会话（UI 主对话流按它筛选出「本会话派出去
///   的子任务」），无父会话（桥接入口直发）时为 NULL；
/// - `status` 是自由字符串（`queued` / `running` / `done` / `failed` /
///   `cancelled` / `interrupted`），与 UI 的状态徽章一一对应；
/// - `result_summary` / `error` 分开存：前者是「Agent 说了什么」，后者是「为什么
///   没跑成」，重启恢复时据此把中断的运行态标成 `interrupted`；
/// - 不挂外键：删掉会话之后委托历史仍应可查（排查「上次派给谁了」最需要它）。
///
/// `automations.catch_up_missed` 是逐条自动化的漏跑策略开关：默认 0（只写
/// `skipped` 审计记录），置 1 时启动后补跑一次错过的计划。
const MIGRATION_V5: &str = r#"
CREATE TABLE IF NOT EXISTS delegations (
    id                TEXT PRIMARY KEY NOT NULL,
    parent_session_id TEXT,
    workspace_id      TEXT,
    target_agent      TEXT NOT NULL,
    agent_name        TEXT NOT NULL DEFAULT '',
    prompt            TEXT NOT NULL DEFAULT '',
    status            TEXT NOT NULL DEFAULT 'queued',
    depth             INTEGER NOT NULL DEFAULT 0,
    percent           INTEGER NOT NULL DEFAULT 0,
    message           TEXT,
    result_summary    TEXT,
    error             TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_delegations_parent_created
    ON delegations (parent_session_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_delegations_status
    ON delegations (status);

ALTER TABLE automations ADD COLUMN catch_up_missed INTEGER NOT NULL DEFAULT 0;
"#;

/// 迁移 6：待办优先级（0 低 / 1 普通 / 2 高）。
///
/// 看板的「新建待办」弹窗让用户选优先级；默认 1，老数据无需回填。
const MIGRATION_V6: &str = r#"
ALTER TABLE todos ADD COLUMN priority INTEGER NOT NULL DEFAULT 1;
"#;

/// 迁移 7：委托子会话 id。
///
/// 委托真正跑在一个独立会话里（浏览器/数据库里都能单独打开），
/// 只靠 `parent_session_id` 反查既慢又丢信息，所以把子会话 id 直接记在委托行上。
const MIGRATION_V7: &str = r#"
ALTER TABLE delegations ADD COLUMN child_session_id TEXT;
"#;

/// 迁移 8：会话排队消息（`queued_prompts`）。
///
/// 工作台的排队消息原先只在视图内存里，重启就丢。这里落表：
///
/// - 每行一条待发消息，`position` 决定同会话内的发送顺序（0 起）；
/// - `files_json` / `images_json` 保存入队时摘下来的附件（原始 JSON 文本）；
/// - `paused` 记该会话的队列暂停态（Stop / 回合出错后不自动开下一轮）；
/// - `session_id` 挂 `ON DELETE CASCADE`：删会话时连同排队消息一起清掉。
const MIGRATION_V8: &str = r#"
CREATE TABLE IF NOT EXISTS queued_prompts (
    id          TEXT PRIMARY KEY NOT NULL,
    session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    text        TEXT NOT NULL,
    files_json  TEXT,
    images_json TEXT,
    paused      INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_queued_prompts_session_position
    ON queued_prompts (session_id, position);
"#;

/// 迁移 9：会话置顶与归档（`sessions.pinned_at` / `sessions.archived_at`）。
///
/// 两列都是可空 INTEGER 时间戳（毫秒），老库补列后为 NULL：
/// - `pinned_at`：置顶时刻；同工作区里置顶行排在未置顶之前；
/// - `archived_at`：归档时刻；非 NULL 的会话从活动树 / 首页 Pickup 移出，
///   只在「已归档」区可见，恢复时清回 NULL。非正值视为无效时间戳，
///   读取时按未设置处理，恢复时一并清掉。
const MIGRATION_V9: &str = r#"
ALTER TABLE sessions ADD COLUMN pinned_at INTEGER;
ALTER TABLE sessions ADD COLUMN archived_at INTEGER;

CREATE INDEX IF NOT EXISTS idx_sessions_workspace_pinned
    ON sessions (workspace_id, pinned_at DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_workspace_archived
    ON sessions (workspace_id, archived_at DESC);
"#;

/// 迁移 10：Swarm 共享消息板与独立 Side Chat 持久化表。
const MIGRATION_V10: &str = r#"
CREATE TABLE IF NOT EXISTS swarm_boards (
    swarm_id               TEXT PRIMARY KEY NOT NULL,
    coordinator_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    title                  TEXT NOT NULL,
    status                 TEXT NOT NULL DEFAULT 'idle',
    source                 TEXT NOT NULL DEFAULT 'local',
    goal                   TEXT,
    created_at             TEXT NOT NULL,
    updated_at             INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_swarm_boards_coordinator
    ON swarm_boards (coordinator_session_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS swarm_members (
    swarm_id        TEXT NOT NULL REFERENCES swarm_boards(swarm_id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    session_id      TEXT,
    role            TEXT NOT NULL DEFAULT 'worker',
    state           TEXT NOT NULL DEFAULT 'waiting',
    quota_paused    INTEGER NOT NULL DEFAULT 0,
    model           TEXT,
    workspace_mode  TEXT NOT NULL DEFAULT 'inherit',
    channels_json   TEXT NOT NULL DEFAULT '["general"]',
    last_read_seq   INTEGER NOT NULL DEFAULT 0,
    last_post_seq   INTEGER NOT NULL DEFAULT 0,
    summary         TEXT,
    PRIMARY KEY (swarm_id, name)
);

CREATE TABLE IF NOT EXISTS swarm_posts (
    swarm_id      TEXT NOT NULL REFERENCES swarm_boards(swarm_id) ON DELETE CASCADE,
    seq           INTEGER NOT NULL,
    agent         TEXT NOT NULL,
    text          TEXT NOT NULL,
    time          TEXT NOT NULL,
    kind          TEXT NOT NULL DEFAULT 'normal',
    channel       TEXT NOT NULL DEFAULT 'general',
    mentions_json TEXT NOT NULL DEFAULT '[]',
    refs_json     TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (swarm_id, seq)
);

CREATE TABLE IF NOT EXISTS side_chat_settings (
    session_id   TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    answer_agent TEXT,
    updated_at   INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS side_chat_entries (
    id             TEXT PRIMARY KEY NOT NULL,
    session_id     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    question       TEXT NOT NULL,
    quote          TEXT,
    agent_id       TEXT NOT NULL,
    model          TEXT,
    answered_model TEXT,
    effort         TEXT,
    route          TEXT NOT NULL DEFAULT 'hidden',
    status         TEXT NOT NULL DEFAULT 'answering',
    answer         TEXT NOT NULL DEFAULT '',
    steps_json     TEXT NOT NULL DEFAULT '[]',
    steers_json    TEXT NOT NULL DEFAULT '[]',
    saw_json       TEXT,
    error          TEXT,
    asked_at       INTEGER NOT NULL,
    answered_at    INTEGER
);

CREATE INDEX IF NOT EXISTS idx_side_chat_entries_session_time
    ON side_chat_entries (session_id, asked_at ASC);
"#;

/// 全部迁移，按版本号升序。
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: MIGRATION_V1,
    },
    Migration {
        version: 2,
        sql: MIGRATION_V2,
    },
    Migration {
        version: 3,
        sql: MIGRATION_V3,
    },
    Migration {
        version: 4,
        sql: MIGRATION_V4,
    },
    Migration {
        version: 5,
        sql: MIGRATION_V5,
    },
    Migration {
        version: 6,
        sql: MIGRATION_V6,
    },
    Migration {
        version: 7,
        sql: MIGRATION_V7,
    },
    Migration {
        version: 8,
        sql: MIGRATION_V8,
    },
    Migration {
        version: 9,
        sql: MIGRATION_V9,
    },
    Migration {
        version: 10,
        sql: MIGRATION_V10,
    },
];

/// 当前代码期望的 Schema 版本。
pub const LATEST_VERSION: i64 = 10;

/// 会话的置顶 / 归档时间戳（`None` 表示未置顶 / 未归档）。
///
/// `Session` 模型保持原样以兼容既有查询；这两列由 [`crate::SessionRepo`]
/// 的 `activity` / `set_pinned` / `set_archived` 读写。读取时非正值按
/// 未设置处理，避免手工改库留下的 0 / 负值被当成有效时间戳。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionPinArchive {
    /// 置顶时刻（毫秒）。
    pub pinned_at: Option<i64>,
    /// 归档时刻（毫秒）。
    pub archived_at: Option<i64>,
}

/// 应用所有未执行的迁移（幂等、原子）。
pub(crate) fn migrate(db: &Db) -> Result<(), DbError> {
    db.with_tx(|tx| {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version    INTEGER PRIMARY KEY NOT NULL,
                 applied_at INTEGER NOT NULL
             );",
        )?;

        let applied: i64 = tx.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?;

        for migration in MIGRATIONS {
            if migration.version <= applied {
                continue;
            }
            tx.execute_batch(migration.sql)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                params![migration.version, now_ms()],
            )?;
        }

        // 给外部工具（sqlite3 CLI、备份校验脚本）一个「这个库是什么版本」的快捷读数。
        tx.pragma_update(None, "user_version", LATEST_VERSION)?;
        Ok(())
    })
}
