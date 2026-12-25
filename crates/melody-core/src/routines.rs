//! 本地定时任务（Routines）的持久化模型。
//!
//! 数据只落在配置根目录下的 `routines.json`（原子写盘：`.tmp` + `fsync` +
//! `rename`），与 `config.json` 分开存放，避免把用户配置和任务列表耦合在
//! 同一个文件里。这里只负责模型、校验、下一次运行时间与到期判断的纯计算
//! 以及读写；真正的低频调度器在 `melody-app` 壳层里。

use std::{
    collections::BTreeSet,
    fs,
    hash::{Hash, Hasher},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::config::DEFAULT_BOT_AGENT_PRESET;

/// 定时任务文件名。
pub const ROUTINES_FILE_NAME: &str = "routines.json";
/// 原子写盘使用的临时文件名。
pub const ROUTINES_TMP_FILE_NAME: &str = "routines.json.tmp";
/// 当前任务文件结构版本。
pub const ROUTINES_VERSION: u32 = 1;
/// 任务名称最大字符数。
pub const ROUTINE_NAME_MAX_CHARS: usize = 120;
/// 名称留空时从提示词首行截取的字符数。
pub const ROUTINE_NAME_FROM_PROMPT: usize = 60;
/// 提示词最大字符数。
pub const ROUTINE_PROMPT_MAX_CHARS: usize = 100_000;
/// 间隔任务的最小间隔（分钟）。
pub const ROUTINE_INTERVAL_MIN_MINUTES: u32 = 5;
/// 间隔任务的最大间隔（分钟）。
pub const ROUTINE_INTERVAL_MAX_MINUTES: u32 = 720;
/// 默认间隔（分钟）。
pub const ROUTINE_INTERVAL_DEFAULT_MINUTES: u32 = 60;
/// 默认每日时间（UTC）。
pub const ROUTINE_DAILY_DEFAULT_TIME: &str = "09:00";
/// 最多保存的任务数。
pub const ROUTINE_MAX_COUNT: usize = 200;
/// 每个任务最多保留的运行历史条数。
pub const ROUTINE_RUN_HISTORY_MAX: usize = 20;
/// 运行失败原因最多保留的字符数。
pub const ROUTINE_RUN_ERROR_MAX_CHARS: usize = 500;

/// 一天的毫秒数。
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// 定时任务的触发方式。
///
/// 每日时间按 UTC 墙钟解释（`std` 不提供本地时区偏移，界面会明确标注 UTC，
/// 不假装是本地时间）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RoutineSchedule {
    /// 每隔 `minutes` 分钟运行一次。
    Every {
        /// 间隔分钟数（5–720）。
        minutes: u32,
    },
    /// 每天在 `time`（`HH:MM`，UTC）运行一次。
    Daily {
        /// `HH:MM` 格式的 UTC 时间。
        time: String,
    },
    /// 在 `at_ms` 运行一次（Unix 毫秒时间戳，UTC）。
    At {
        /// 计划运行时间（Unix 毫秒时间戳）。
        at_ms: i64,
    },
}

impl Default for RoutineSchedule {
    fn default() -> Self {
        Self::Every {
            minutes: ROUTINE_INTERVAL_DEFAULT_MINUTES,
        }
    }
}

/// 触发方式的大类（表单切换用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoutineScheduleKind {
    /// 按间隔。
    #[default]
    Every,
    /// 每日固定时间。
    Daily,
    /// 一次性时间点。
    At,
}

impl RoutineSchedule {
    /// 触发方式的大类。
    pub fn kind(&self) -> RoutineScheduleKind {
        match self {
            Self::Every { .. } => RoutineScheduleKind::Every,
            Self::Daily { .. } => RoutineScheduleKind::Daily,
            Self::At { .. } => RoutineScheduleKind::At,
        }
    }

    /// 修正越界 / 非法字段：间隔钳制到 5–720，每日时间规范成 `HH:MM`。
    pub fn sanitize(&mut self) {
        match self {
            Self::Every { minutes } => {
                *minutes =
                    (*minutes).clamp(ROUTINE_INTERVAL_MIN_MINUTES, ROUTINE_INTERVAL_MAX_MINUTES);
            }
            Self::Daily { time } => {
                *time = parse_daily_time(time)
                    .unwrap_or_else(|| ROUTINE_DAILY_DEFAULT_TIME.to_string());
            }
            Self::At { at_ms } => {
                *at_ms = (*at_ms).max(0);
            }
        }
    }
}

/// 解析并规范化 `HH:MM`（UTC）时间；非法输入返回 `None`。
///
/// 允许 `H:MM` 与首尾空白，输出始终是两位小时 + 两位分钟。
pub fn parse_daily_time(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let (hour, minute) = trimmed.split_once(':')?;
    if minute.contains(':') {
        return None;
    }
    let hour: u32 = hour.trim().parse().ok()?;
    let minute: u32 = minute.trim().parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(format!("{hour:02}:{minute:02}"))
}

/// 解析 `YYYY-MM-DD HH:MM`（UTC，也接受 `T` 分隔与 `UTC` 后缀）成毫秒时间戳。
pub fn parse_utc_datetime(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    let without_suffix = trimmed
        .strip_suffix("UTC")
        .map(str::trim_end)
        .unwrap_or(trimmed);
    let (date, time) = without_suffix.split_once([' ', 'T', 't'])?;
    let mut date_parts = date.split('-');
    let year = date_parts.next()?;
    let month = date_parts.next()?;
    let day = date_parts.next()?;
    if date_parts.next().is_some() || year.len() != 4 {
        return None;
    }
    if !year.bytes().all(|byte| byte.is_ascii_digit())
        || !month.bytes().all(|byte| byte.is_ascii_digit())
        || !day.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let year: i64 = year.parse().ok()?;
    let month: u32 = month.parse().ok()?;
    let day: u32 = day.parse().ok()?;
    if !(1970..=9999).contains(&year) || month == 0 || month > 12 {
        return None;
    }
    if day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let time = parse_daily_time(time)?;
    let (hour, minute) = time.split_once(':')?;
    let hour: i64 = hour.parse().ok()?;
    let minute: i64 = minute.parse().ok()?;
    let days = days_from_civil(year, month, day);
    days.checked_mul(DAY_MS)?
        .checked_add(hour * 3_600_000 + minute * 60_000)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// 一次运行在调度层的启动结果。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineRunStatus {
    /// 会话已成功启动，提示词交给引擎。
    Succeeded,
    /// 启动失败（没有活动工作区 / 引擎不可用等）。
    #[default]
    Failed,
}

/// 一条运行历史记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutineRun {
    /// 启动结果。
    pub status: RoutineRunStatus,
    /// 开始时间（毫秒时间戳）。
    pub started_at_ms: i64,
    /// 结束时间（毫秒时间戳）；调度启动是同步判定，通常与开始时间一致。
    pub finished_at_ms: i64,
    /// 关联的会话 id；调度层拿不到时为 `None`。
    pub session_id: Option<String>,
    /// 失败原因（仅失败时有值）。
    pub error: Option<String>,
}

impl Default for RoutineRun {
    fn default() -> Self {
        Self {
            status: RoutineRunStatus::Failed,
            started_at_ms: 0,
            finished_at_ms: 0,
            session_id: None,
            error: None,
        }
    }
}

impl RoutineRun {
    fn sanitize(&mut self) {
        self.started_at_ms = self.started_at_ms.max(0);
        self.finished_at_ms = self.finished_at_ms.max(self.started_at_ms);
        self.session_id = self
            .session_id
            .take()
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
        self.error = self
            .error
            .take()
            .map(|error| truncate_chars(error.trim(), ROUTINE_RUN_ERROR_MAX_CHARS))
            .filter(|error| !error.is_empty());
    }
}

/// 一个本地定时任务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Routine {
    /// 稳定 id（`r-` + 12 位十六进制）。
    pub id: String,
    /// 展示名；留空时从提示词首行派生。
    pub name: String,
    /// 运行时发送的提示词。
    pub prompt: String,
    /// 触发方式。
    pub schedule: RoutineSchedule,
    /// 运行使用的 Agent 预设 id。
    pub agent_preset: String,
    /// 是否启用（启用开关，与暂停独立）。
    pub enabled: bool,
    /// 是否暂停；暂停时不会到期，也不会展示下一次运行时间。
    pub paused: bool,
    /// 上次运行时间（毫秒时间戳）；尚未运行过为 `None`。
    pub last_run_ms: Option<i64>,
    /// 最近的运行历史（旧 → 新，最多 [`ROUTINE_RUN_HISTORY_MAX`] 条）。
    pub runs: Vec<RoutineRun>,
    /// 创建时间（毫秒时间戳）。
    pub created_at_ms: i64,
    /// 最后修改时间（毫秒时间戳）。
    pub updated_at_ms: i64,
}

impl Default for Routine {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            prompt: String::new(),
            schedule: RoutineSchedule::default(),
            agent_preset: DEFAULT_BOT_AGENT_PRESET.to_string(),
            enabled: true,
            paused: false,
            last_run_ms: None,
            runs: Vec::new(),
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }
}

impl Routine {
    /// 修正单个任务的字段（不处理名称派生与 id 去重，那由列表统一负责）。
    pub fn sanitize(&mut self) {
        self.id = self.id.trim().to_string();
        self.name = truncate_chars(self.name.trim(), ROUTINE_NAME_MAX_CHARS);
        self.prompt = truncate_chars(self.prompt.trim(), ROUTINE_PROMPT_MAX_CHARS);
        self.schedule.sanitize();
        self.agent_preset = self.agent_preset.trim().to_string();
        if self.agent_preset.is_empty() {
            self.agent_preset = DEFAULT_BOT_AGENT_PRESET.to_string();
        }
        if self.last_run_ms.is_some_and(|ms| ms < 0) {
            self.last_run_ms = None;
        }
        if self.runs.len() > ROUTINE_RUN_HISTORY_MAX {
            let excess = self.runs.len() - ROUTINE_RUN_HISTORY_MAX;
            self.runs.drain(0..excess);
        }
        for run in &mut self.runs {
            run.sanitize();
        }
        self.created_at_ms = self.created_at_ms.max(0);
        self.updated_at_ms = self.updated_at_ms.max(0);
    }

    /// 是否处于活跃调度状态：已启用且未暂停。
    pub fn is_active(&self) -> bool {
        self.enabled && !self.paused
    }

    /// 下一次计划运行时间（毫秒时间戳）；停用或暂停时返回 `None`。
    ///
    /// 预览与 [`Routine::is_due`] 严格一致：返回值不晚于 `now_ms` 即表示已到期。
    ///
    /// - 间隔任务：从上次运行（从未运行过则从创建时间）起算一个间隔；
    /// - 每日任务：从上次运行（从未运行过则从创建时间）之后的下一个 `HH:MM`（UTC）；
    /// - 一次性任务：`at_ms`，已经运行过该时间点后返回 `None`。
    pub fn next_run_ms(&self, _now_ms: i64) -> Option<i64> {
        if !self.is_active() {
            return None;
        }
        let base = self.last_run_ms.unwrap_or(self.created_at_ms).max(0);
        match &self.schedule {
            RoutineSchedule::Every { minutes } => {
                let interval = i64::from(*minutes) * 60_000;
                Some(base.saturating_add(interval))
            }
            RoutineSchedule::Daily { time } => {
                let (hour, minute) = parse_daily_time(time)
                    .and_then(|normalized| {
                        let (h, m) = normalized.split_once(':')?;
                        Some((h.parse::<i64>().ok()?, m.parse::<i64>().ok()?))
                    })
                    .unwrap_or((9, 0));
                let target_tod = (hour * 60 + minute) * 60_000;
                let day = base.div_euclid(DAY_MS);
                let mut candidate = day * DAY_MS + target_tod;
                if candidate <= base {
                    candidate = candidate.saturating_add(DAY_MS);
                }
                Some(candidate)
            }
            RoutineSchedule::At { at_ms } => {
                let at_ms = *at_ms;
                if at_ms <= 0 || self.last_run_ms.is_some_and(|last| last >= at_ms) {
                    None
                } else {
                    Some(at_ms)
                }
            }
        }
    }

    /// 在 `now_ms` 是否到期；与 [`Routine::next_run_ms`] 一致。
    ///
    /// - 停用或暂停的任务永不到期；
    /// - 下一次计划时间不晚于 `now_ms` 即到期；
    /// - 一次性任务成功运行后会停用，同一时间点不会再次到期。
    pub fn is_due(&self, now_ms: i64) -> bool {
        let now_ms = now_ms.max(0);
        self.next_run_ms(now_ms).is_some_and(|next| now_ms >= next)
    }
}

/// 新建 / 编辑定时任务时的表单草稿。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineDraft {
    /// 展示名（可留空，保存时从提示词首行派生）。
    pub name: String,
    /// 提示词。
    pub prompt: String,
    /// 触发方式。
    pub schedule: RoutineSchedule,
    /// Agent 预设 id。
    pub agent_preset: String,
}

impl Default for RoutineDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            prompt: String::new(),
            schedule: RoutineSchedule::default(),
            agent_preset: DEFAULT_BOT_AGENT_PRESET.to_string(),
        }
    }
}

impl RoutineDraft {
    /// 从已有任务回填表单。
    pub fn from_routine(routine: &Routine) -> Self {
        Self {
            name: routine.name.clone(),
            prompt: routine.prompt.clone(),
            schedule: routine.schedule.clone(),
            agent_preset: routine.agent_preset.clone(),
        }
    }
}

/// 定时任务列表（`routines.json` 的根结构）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutineList {
    /// 结构版本。
    pub version: u32,
    /// 任务列表（按添加顺序）。
    pub routines: Vec<Routine>,
}

impl Default for RoutineList {
    fn default() -> Self {
        Self {
            version: ROUTINES_VERSION,
            routines: Vec::new(),
        }
    }
}

impl RoutineList {
    /// 修正全部任务：丢弃空提示词、派生名称、补齐默认预设、去重 id、限制数量。
    pub fn sanitize(&mut self) {
        if self.version == 0 {
            self.version = ROUTINES_VERSION;
        }
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(self.routines.len());
        for mut routine in std::mem::take(&mut self.routines) {
            routine.sanitize();
            if routine.prompt.is_empty() {
                continue;
            }
            if routine.name.is_empty() {
                routine.name = name_from_prompt(&routine.prompt);
            }
            if routine.name.is_empty() {
                continue;
            }
            if routine.id.is_empty() || !seen.insert(routine.id.clone()) {
                routine.id = new_routine_id(routine.created_at_ms);
                seen.insert(routine.id.clone());
            }
            out.push(routine);
            if out.len() >= ROUTINE_MAX_COUNT {
                break;
            }
        }
        self.routines = out;
    }

    /// 按 id 取任务。
    pub fn get(&self, id: &str) -> Option<&Routine> {
        self.routines.iter().find(|routine| routine.id == id)
    }

    /// 新增任务；提示词为空或已达数量上限时返回 `None`。
    pub fn add(&mut self, draft: RoutineDraft, now_ms: i64) -> Option<String> {
        if self.routines.len() >= ROUTINE_MAX_COUNT {
            return None;
        }
        let now_ms = now_ms.max(0);
        let mut routine = Routine {
            id: new_routine_id(now_ms),
            name: draft.name,
            prompt: draft.prompt,
            schedule: draft.schedule,
            agent_preset: draft.agent_preset,
            enabled: true,
            paused: false,
            last_run_ms: None,
            runs: Vec::new(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        routine.sanitize();
        if routine.prompt.is_empty() {
            return None;
        }
        if routine.name.is_empty() {
            routine.name = name_from_prompt(&routine.prompt);
        }
        if routine.name.is_empty() {
            return None;
        }
        let mut id = routine.id.clone();
        while self.routines.iter().any(|existing| existing.id == id) {
            id = new_routine_id(now_ms);
        }
        routine.id = id.clone();
        self.routines.push(routine);
        self.sanitize();
        Some(id)
    }

    /// 修改任务；任务不存在或草稿无效时返回 `false`。
    pub fn update(&mut self, id: &str, draft: RoutineDraft, now_ms: i64) -> bool {
        let Some(index) = self.routines.iter().position(|routine| routine.id == id) else {
            return false;
        };
        let existing = &self.routines[index];
        let mut next = Routine {
            id: existing.id.clone(),
            name: draft.name,
            prompt: draft.prompt,
            schedule: draft.schedule,
            agent_preset: draft.agent_preset,
            enabled: existing.enabled,
            paused: existing.paused,
            last_run_ms: existing.last_run_ms,
            runs: existing.runs.clone(),
            created_at_ms: existing.created_at_ms,
            updated_at_ms: now_ms.max(0),
        };
        next.sanitize();
        if next.prompt.is_empty() {
            return false;
        }
        if next.name.is_empty() {
            next.name = name_from_prompt(&next.prompt);
        }
        if next.name.is_empty() {
            return false;
        }
        self.routines[index] = next;
        true
    }

    /// 启用 / 停用任务；状态未变化或任务不存在时返回 `false`。
    pub fn set_enabled(&mut self, id: &str, enabled: bool, now_ms: i64) -> bool {
        let Some(routine) = self.routines.iter_mut().find(|routine| routine.id == id) else {
            return false;
        };
        if routine.enabled == enabled {
            return false;
        }
        routine.enabled = enabled;
        routine.updated_at_ms = now_ms.max(0);
        true
    }

    /// 设置暂停状态（与启用开关独立）；状态未变化或任务不存在时返回 `false`。
    pub fn set_paused(&mut self, id: &str, paused: bool, now_ms: i64) -> bool {
        let Some(routine) = self.routines.iter_mut().find(|routine| routine.id == id) else {
            return false;
        };
        if routine.paused == paused {
            return false;
        }
        routine.paused = paused;
        routine.updated_at_ms = now_ms.max(0);
        true
    }

    /// 暂停任务；状态未变化或任务不存在时返回 `false`。
    pub fn pause(&mut self, id: &str, now_ms: i64) -> bool {
        self.set_paused(id, true, now_ms)
    }

    /// 继续已暂停的任务；状态未变化或任务不存在时返回 `false`。
    pub fn resume(&mut self, id: &str, now_ms: i64) -> bool {
        self.set_paused(id, false, now_ms)
    }

    /// 删除任务；任务不存在时返回 `false`。
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.routines.len();
        self.routines.retain(|routine| routine.id != id);
        self.routines.len() != before
    }

    /// 记录一次成功启动：写入 `last_run_ms` 与运行历史；一次性任务随后停用。
    pub fn record_success(&mut self, id: &str, at_ms: i64, session_id: Option<String>) -> bool {
        let Some(routine) = self.routines.iter_mut().find(|routine| routine.id == id) else {
            return false;
        };
        let at_ms = at_ms.max(0);
        let mut run = RoutineRun {
            status: RoutineRunStatus::Succeeded,
            started_at_ms: at_ms,
            finished_at_ms: at_ms,
            session_id,
            error: None,
        };
        run.sanitize();
        push_run(routine, run);
        routine.last_run_ms = Some(at_ms);
        if matches!(routine.schedule, RoutineSchedule::At { .. }) {
            routine.enabled = false;
        }
        routine.updated_at_ms = at_ms;
        true
    }

    /// 记录一次启动失败：不更新 `last_run_ms`（下一 tick 仍可重试），只追加失败历史。
    pub fn record_failure(&mut self, id: &str, at_ms: i64, error: &str) -> bool {
        let Some(routine) = self.routines.iter_mut().find(|routine| routine.id == id) else {
            return false;
        };
        let at_ms = at_ms.max(0);
        let message = error.trim();
        let mut run = RoutineRun {
            status: RoutineRunStatus::Failed,
            started_at_ms: at_ms,
            finished_at_ms: at_ms,
            session_id: None,
            error: Some(if message.is_empty() {
                "未知错误".to_string()
            } else {
                truncate_chars(message, ROUTINE_RUN_ERROR_MAX_CHARS)
            }),
        };
        run.sanitize();
        push_run(routine, run);
        routine.updated_at_ms = at_ms;
        true
    }

    /// 兼容入口：记录一次成功运行（等价于 [`RoutineList::record_success`] 且无会话 id）。
    pub fn record_run(&mut self, id: &str, at_ms: i64) -> bool {
        self.record_success(id, at_ms, None)
    }

    /// 在 `now_ms` 到期的启用任务（按列表顺序）。
    pub fn due_routines(&self, now_ms: i64) -> Vec<Routine> {
        self.routines
            .iter()
            .filter(|routine| routine.is_due(now_ms))
            .cloned()
            .collect()
    }
}

fn push_run(routine: &mut Routine, run: RoutineRun) {
    routine.runs.push(run);
    if routine.runs.len() > ROUTINE_RUN_HISTORY_MAX {
        let excess = routine.runs.len() - ROUTINE_RUN_HISTORY_MAX;
        routine.runs.drain(0..excess);
    }
}

/// 定时任务读写错误。
#[derive(Debug, thiserror::Error)]
pub enum RoutineError {
    /// 读取失败。
    #[error("读取定时任务失败：{path}")]
    Read {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// 写入失败。
    #[error("写入定时任务失败：{path}")]
    Write {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 I/O 错误。
        #[source]
        source: std::io::Error,
    },
    /// JSON 解析失败。
    #[error("解析定时任务失败：{path}")]
    Parse {
        /// 出错的路径。
        path: PathBuf,
        /// 底层 JSON 错误。
        #[source]
        source: serde_json::Error,
    },
    /// JSON 序列化失败。
    #[error("序列化定时任务失败")]
    Serialize(#[source] serde_json::Error),
}

/// `routines.json` 的读写入口。
#[derive(Debug, Clone)]
pub struct RoutineStore {
    root: PathBuf,
}

impl RoutineStore {
    /// 以给定配置根目录作为存储位置。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 配置根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `routines.json` 的完整路径。
    pub fn path(&self) -> PathBuf {
        self.root.join(ROUTINES_FILE_NAME)
    }

    /// 读取任务列表；任何失败都降级为空列表并记录日志，绝不 panic。
    pub fn load(&self) -> RoutineList {
        match self.read() {
            Ok(mut list) => {
                list.sanitize();
                list
            }
            Err(error) => {
                tracing::warn!(%error, "定时任务加载失败，已回退空列表");
                RoutineList::default()
            }
        }
    }

    /// 读取任务列表，把失败原因交给调用方。
    ///
    /// - 文件不存在：返回空列表；
    /// - JSON 损坏：返回 [`RoutineError::Parse`]；
    /// - 其他 I/O 错误：返回 [`RoutineError::Read`]。
    pub fn read(&self) -> Result<RoutineList, RoutineError> {
        let path = self.path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(RoutineList::default()),
            Err(source) => return Err(RoutineError::Read { path, source }),
        };
        let mut list = serde_json::from_str::<RoutineList>(&text)
            .map_err(|source| RoutineError::Parse { path, source })?;
        list.sanitize();
        Ok(list)
    }

    /// 原子写入任务列表：`.tmp` + `fsync` + `rename`。
    pub fn save(&self, list: &RoutineList) -> Result<(), RoutineError> {
        fs::create_dir_all(&self.root).map_err(|source| RoutineError::Write {
            path: self.root.clone(),
            source,
        })?;

        let mut normalized = list.clone();
        normalized.sanitize();

        let mut json = serde_json::to_vec_pretty(&normalized).map_err(RoutineError::Serialize)?;
        json.push(b'\n');

        let path = self.path();
        let tmp_path = self.root.join(ROUTINES_TMP_FILE_NAME);
        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(&json)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(source) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(RoutineError::Write {
                path: tmp_path,
                source,
            });
        }
        if let Err(source) = fs::rename(&tmp_path, &path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(RoutineError::Write { path, source });
        }
        Ok(())
    }
}

/// 把毫秒时间戳格式化成 `YYYY-MM-DD HH:MM UTC`。
pub fn format_utc_minute(ms: i64) -> String {
    let day = ms.div_euclid(DAY_MS);
    let tod = ms.rem_euclid(DAY_MS);
    let (year, month, day_of_month) = civil_from_days(day);
    let hour = tod / 3_600_000;
    let minute = (tod % 3_600_000) / 60_000;
    format!("{year:04}-{month:02}-{day_of_month:02} {hour:02}:{minute:02} UTC")
}

/// 从公历年月日换算 Unix 纪元天数（Howard Hinnant 算法）。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let yoe = (adjusted_year - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// 从 Unix 纪元天数换算公历年月日（Howard Hinnant 算法）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// 名称留空时从提示词首行派生一个可读名称。
fn name_from_prompt(prompt: &str) -> String {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    truncate_chars(line, ROUTINE_NAME_FROM_PROMPT)
}

/// 按字符数截断（不会切坏多字节字符）。
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

/// 生成一个本地唯一 id：`r-` + 12 位十六进制。
fn new_routine_id(seed_ms: i64) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    seed_ms.hash(&mut hasher);
    seq.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    let value = hasher.finish();
    format!("r-{:012x}", value & 0xffff_ffff_ffff)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use tempfile::TempDir;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// 2026-01-01T00:00:00Z。
    const JAN_1_2026: i64 = 1_767_225_600_000;
    /// 2026-01-01T10:00:00Z。
    const JAN_1_2026_10_00: i64 = JAN_1_2026 + 10 * 3_600_000;

    fn draft(name: &str, prompt: &str, schedule: RoutineSchedule) -> RoutineDraft {
        RoutineDraft {
            name: name.to_string(),
            prompt: prompt.to_string(),
            schedule,
            agent_preset: "codex".to_string(),
        }
    }

    #[test]
    fn routines_roundtrip_through_store() -> TestResult {
        let dir = TempDir::new()?;
        let store = RoutineStore::new(dir.path());
        let mut list = RoutineList::default();
        let every_id = list
            .add(
                draft(
                    "每日摘要",
                    "总结今天的改动",
                    RoutineSchedule::Every { minutes: 30 },
                ),
                JAN_1_2026_10_00,
            )
            .ok_or("应能新增间隔任务")?;
        let daily_id = list
            .add(
                draft(
                    "早报",
                    "生成早报",
                    RoutineSchedule::Daily {
                        time: "09:00".to_string(),
                    },
                ),
                JAN_1_2026_10_00,
            )
            .ok_or("应能新增每日任务")?;
        assert_ne!(every_id, daily_id);
        assert!(list.set_enabled(&daily_id, false, JAN_1_2026_10_00));

        store.save(&list)?;
        assert!(store.path().exists());

        let loaded = store.read()?;
        assert_eq!(loaded, list);
        assert_eq!(loaded.routines.len(), 2);
        assert_eq!(
            loaded.get(&every_id).map(|r| r.name.as_str()),
            Some("每日摘要")
        );
        assert!(!loaded.get(&daily_id).map(|r| r.enabled).unwrap_or(true));
        Ok(())
    }

    #[test]
    fn missing_file_loads_empty_list() -> TestResult {
        let dir = TempDir::new()?;
        let store = RoutineStore::new(dir.path());
        let list = store.load();
        assert!(list.routines.is_empty());
        assert_eq!(list.version, ROUTINES_VERSION);
        Ok(())
    }

    #[test]
    fn corrupted_file_loads_empty_list() -> TestResult {
        let dir = TempDir::new()?;
        let store = RoutineStore::new(dir.path());
        fs::write(store.path(), "{ not json")?;
        assert!(store.read().is_err());
        assert!(store.load().routines.is_empty());
        Ok(())
    }

    #[test]
    fn sanitize_trims_clamps_and_drops_invalid() {
        let mut list = RoutineList {
            version: 0,
            routines: vec![
                Routine {
                    id: "  ".to_string(),
                    name: "   ".to_string(),
                    prompt: "  第一行提示词  \n第二行".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 1 },
                    agent_preset: "  ".to_string(),
                    enabled: true,
                    paused: false,
                    last_run_ms: Some(-5),
                    runs: Vec::new(),
                    created_at_ms: -1,
                    updated_at_ms: 10,
                },
                Routine {
                    id: "r-dup".to_string(),
                    name: "重复一".to_string(),
                    prompt: "提示词一".to_string(),
                    schedule: RoutineSchedule::Daily {
                        time: "25:99".to_string(),
                    },
                    agent_preset: " codex ".to_string(),
                    enabled: false,
                    paused: false,
                    last_run_ms: None,
                    runs: Vec::new(),
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
                Routine {
                    id: "r-dup".to_string(),
                    name: "重复二".to_string(),
                    prompt: "提示词二".to_string(),
                    schedule: RoutineSchedule::Daily {
                        time: "7:5".to_string(),
                    },
                    agent_preset: "claude-code".to_string(),
                    enabled: true,
                    paused: false,
                    last_run_ms: None,
                    runs: Vec::new(),
                    created_at_ms: 2,
                    updated_at_ms: 2,
                },
                Routine {
                    id: "r-empty".to_string(),
                    name: "空提示词".to_string(),
                    prompt: "   ".to_string(),
                    ..Routine::default()
                },
            ],
        };
        list.sanitize();

        assert_eq!(list.version, ROUTINES_VERSION);
        assert_eq!(list.routines.len(), 3, "空提示词任务被丢弃");

        let first = &list.routines[0];
        assert!(!first.id.is_empty());
        assert_eq!(first.name, "第一行提示词", "名称留空时从提示词首行派生");
        assert_eq!(first.prompt, "第一行提示词  \n第二行");
        assert_eq!(
            first.schedule,
            RoutineSchedule::Every { minutes: 5 },
            "间隔钳制到下限"
        );
        assert_eq!(first.agent_preset, DEFAULT_BOT_AGENT_PRESET);
        assert_eq!(first.last_run_ms, None);
        assert_eq!(first.created_at_ms, 0);

        let second = &list.routines[1];
        assert_eq!(second.id, "r-dup");
        assert_eq!(
            second.schedule,
            RoutineSchedule::Daily {
                time: ROUTINE_DAILY_DEFAULT_TIME.to_string()
            },
            "非法每日时间回退默认"
        );
        assert_eq!(second.agent_preset, "codex");

        let third = &list.routines[2];
        assert_ne!(third.id, "r-dup", "重复 id 重新生成");
        assert_eq!(
            third.schedule,
            RoutineSchedule::Daily {
                time: "07:05".to_string()
            },
            "每日时间规范化成两位"
        );
    }

    #[test]
    fn sanitize_caps_interval_and_count() {
        let mut list = RoutineList::default();
        for index in 0..(ROUTINE_MAX_COUNT + 5) {
            list.routines.push(Routine {
                id: format!("r-{index:012x}"),
                name: format!("任务 {index}"),
                prompt: "提示词".to_string(),
                schedule: RoutineSchedule::Every { minutes: 99_999 },
                ..Routine::default()
            });
        }
        list.sanitize();
        assert_eq!(list.routines.len(), ROUTINE_MAX_COUNT);
        assert!(list.routines.iter().all(|routine| matches!(
            routine.schedule,
            RoutineSchedule::Every { minutes } if minutes == ROUTINE_INTERVAL_MAX_MINUTES
        )));
    }

    #[test]
    fn add_update_toggle_remove() {
        let mut list = RoutineList::default();
        assert!(list
            .add(draft("", "   ", RoutineSchedule::default()), 100)
            .is_none());

        let id = list
            .add(
                draft("", "  整理今天的提交\n细节", RoutineSchedule::default()),
                100,
            )
            .expect("提示词非空即可新增");
        let routine = list.get(&id).expect("新增后能取到");
        assert_eq!(routine.name, "整理今天的提交");
        assert!(routine.enabled);
        assert_eq!(routine.created_at_ms, 100);

        assert!(list.update(
            &id,
            draft(
                "新名称",
                "新的提示词",
                RoutineSchedule::Daily {
                    time: "8:30".to_string()
                },
            ),
            200,
        ));
        let updated = list.get(&id).expect("更新后仍在");
        assert_eq!(updated.name, "新名称");
        assert_eq!(updated.prompt, "新的提示词");
        assert_eq!(
            updated.schedule,
            RoutineSchedule::Daily {
                time: "08:30".to_string()
            }
        );
        assert_eq!(updated.created_at_ms, 100);
        assert_eq!(updated.updated_at_ms, 200);
        assert!(!list.update("missing", RoutineDraft::default(), 300));

        assert!(list.set_enabled(&id, false, 300));
        assert!(!list.set_enabled(&id, false, 400), "状态未变化返回 false");
        assert!(!list.get(&id).map(|r| r.enabled).unwrap_or(true));

        assert!(list.record_run(&id, 500));
        assert_eq!(list.get(&id).and_then(|r| r.last_run_ms), Some(500));

        assert!(list.remove(&id));
        assert!(!list.remove(&id));
        assert!(list.routines.is_empty());
    }

    #[test]
    fn next_run_for_every_matches_due_and_uses_created_at_when_never_run() {
        let mut routine = Routine {
            enabled: true,
            created_at_ms: JAN_1_2026_10_00,
            schedule: RoutineSchedule::Every { minutes: 30 },
            ..Routine::default()
        };
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026_10_00 + 30 * 60_000),
            "从未运行过时从创建时间起算"
        );
        assert!(!routine.is_due(JAN_1_2026_10_00 + 29 * 60_000));
        assert!(routine.is_due(JAN_1_2026_10_00 + 30 * 60_000));

        routine.last_run_ms = Some(JAN_1_2026_10_00 - 10 * 60_000);
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026_10_00 + 20 * 60_000),
            "上次运行仍在间隔内时从上次起算"
        );

        routine.last_run_ms = Some(JAN_1_2026_10_00 - 90 * 60_000);
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026_10_00 - 60 * 60_000),
            "已经错过时预览保留原定时间（不再假装从现在重算）"
        );
        assert!(routine.is_due(JAN_1_2026_10_00), "已错过即到期，与预览一致");

        routine.enabled = false;
        assert_eq!(routine.next_run_ms(JAN_1_2026_10_00), None);
        assert!(!routine.is_due(JAN_1_2026_10_00));
    }

    #[test]
    fn next_run_for_daily_rolls_to_next_day() {
        let mut routine = Routine {
            enabled: true,
            created_at_ms: JAN_1_2026_10_00,
            schedule: RoutineSchedule::Daily {
                time: "12:30".to_string(),
            },
            ..Routine::default()
        };
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026 + 12 * 3_600_000 + 30 * 60_000),
            "当天尚未到点时落在当天"
        );

        routine.created_at_ms = JAN_1_2026 + 8 * 3_600_000;
        routine.schedule = RoutineSchedule::Daily {
            time: "09:00".to_string(),
        };
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026 + 9 * 3_600_000),
            "当天已过点但尚未运行：预览仍停在应运行的时间点（已到期）"
        );
        assert!(routine.is_due(JAN_1_2026_10_00));

        routine.last_run_ms = Some(JAN_1_2026 + 9 * 3_600_000);
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026 + DAY_MS + 9 * 3_600_000),
            "跑过当天后落到次日"
        );
        assert!(!routine.is_due(JAN_1_2026_10_00));

        routine.enabled = false;
        assert_eq!(routine.next_run_ms(JAN_1_2026_10_00), None);
    }

    #[test]
    fn due_selection_respects_enabled_interval_and_daily() {
        let every = Routine {
            id: "r-every".to_string(),
            name: "间隔".to_string(),
            prompt: "提示词".to_string(),
            schedule: RoutineSchedule::Every { minutes: 30 },
            enabled: true,
            last_run_ms: None,
            created_at_ms: JAN_1_2026_10_00,
            updated_at_ms: JAN_1_2026_10_00,
            ..Routine::default()
        };
        // 刚创建：未满一个间隔不到期。
        assert!(!every.is_due(JAN_1_2026_10_00));
        assert!(!every.is_due(JAN_1_2026_10_00 + 29 * 60_000));
        // 满 30 分钟到期；记录运行后重新计时。
        assert!(every.is_due(JAN_1_2026_10_00 + 30 * 60_000));
        let mut ran = every.clone();
        ran.last_run_ms = Some(JAN_1_2026_10_00 + 30 * 60_000);
        assert!(!ran.is_due(JAN_1_2026_10_00 + 59 * 60_000));
        assert!(ran.is_due(JAN_1_2026_10_00 + 60 * 60_000));

        // 停用任务永不到期。
        let mut disabled = every.clone();
        disabled.enabled = false;
        assert!(!disabled.is_due(JAN_1_2026_10_00 + 24 * 3_600_000));

        // 每日 09:00 UTC：创建于 08:00，09:00 到期；创建于 10:00 则当天不补跑。
        let daily = Routine {
            id: "r-daily".to_string(),
            name: "每日".to_string(),
            prompt: "提示词".to_string(),
            schedule: RoutineSchedule::Daily {
                time: "09:00".to_string(),
            },
            enabled: true,
            last_run_ms: None,
            created_at_ms: JAN_1_2026 + 8 * 3_600_000,
            updated_at_ms: JAN_1_2026 + 8 * 3_600_000,
            ..Routine::default()
        };
        assert!(!daily.is_due(JAN_1_2026 + 8 * 3_600_000));
        assert!(daily.is_due(JAN_1_2026 + 9 * 3_600_000));
        let mut daily_ran = daily.clone();
        daily_ran.last_run_ms = Some(JAN_1_2026 + 9 * 3_600_000);
        assert!(!daily_ran.is_due(JAN_1_2026 + 23 * 3_600_000));
        assert!(daily_ran.is_due(JAN_1_2026 + DAY_MS + 9 * 3_600_000));

        let mut created_late = daily.clone();
        created_late.created_at_ms = JAN_1_2026 + 10 * 3_600_000;
        assert!(
            !created_late.is_due(JAN_1_2026 + 10 * 3_600_000),
            "创建时间晚于当天计划时间时不补跑"
        );
        assert!(created_late.is_due(JAN_1_2026 + DAY_MS + 9 * 3_600_000));

        // 列表筛选只返回到期的启用任务，并保持原顺序。
        let list = RoutineList {
            routines: vec![
                every.clone(),
                disabled.clone(),
                daily.clone(),
                Routine {
                    id: "r-future".to_string(),
                    created_at_ms: JAN_1_2026_10_00 + 10 * 60_000,
                    ..every.clone()
                },
            ],
            ..RoutineList::default()
        };
        let due = list.due_routines(JAN_1_2026_10_00 + 30 * 60_000);
        assert_eq!(
            due.iter()
                .map(|routine| routine.id.as_str())
                .collect::<Vec<_>>(),
            vec!["r-every", "r-daily"],
            "停用与未到期任务不进入调度"
        );
    }

    #[test]
    fn utc_minute_formatting_matches_known_instants() {
        assert_eq!(format_utc_minute(JAN_1_2026), "2026-01-01 00:00 UTC");
        assert_eq!(format_utc_minute(JAN_1_2026_10_00), "2026-01-01 10:00 UTC");
        assert_eq!(
            format_utc_minute(JAN_1_2026 + DAY_MS + 9 * 3_600_000 + 5 * 60_000),
            "2026-01-02 09:05 UTC"
        );
    }

    #[test]
    fn parse_daily_time_accepts_and_rejects() {
        assert_eq!(parse_daily_time(" 9:05 "), Some("09:05".to_string()));
        assert_eq!(parse_daily_time("23:59"), Some("23:59".to_string()));
        assert_eq!(parse_daily_time("24:00"), None);
        assert_eq!(parse_daily_time("12:60"), None);
        assert_eq!(parse_daily_time("12"), None);
        assert_eq!(parse_daily_time("12:30:00"), None);
        assert_eq!(parse_daily_time("ab:cd"), None);
    }

    #[test]
    fn parse_utc_datetime_accepts_known_instants_and_rejects_bad_input() {
        assert_eq!(parse_utc_datetime("2026-01-01 00:00"), Some(JAN_1_2026));
        assert_eq!(
            parse_utc_datetime(" 2026-01-01T10:00 UTC "),
            Some(JAN_1_2026_10_00)
        );
        assert_eq!(
            parse_utc_datetime("2024-02-29 12:30"),
            Some(1_709_209_800_000)
        );
        assert_eq!(parse_utc_datetime("2025-02-29 12:30"), None);
        assert_eq!(parse_utc_datetime("2026-13-01 00:00"), None);
        assert_eq!(parse_utc_datetime("2026-01-32 00:00"), None);
        assert_eq!(parse_utc_datetime("2026-01-01 24:00"), None);
        assert_eq!(parse_utc_datetime("2026-01-01"), None);
        assert_eq!(parse_utc_datetime("not a time"), None);
    }

    #[test]
    fn pause_and_resume_are_independent_from_enabled() {
        let mut list = RoutineList::default();
        let id = list
            .add(
                draft("间隔", "提示词", RoutineSchedule::Every { minutes: 30 }),
                JAN_1_2026_10_00,
            )
            .expect("新增成功");
        let due_at = JAN_1_2026_10_00 + 30 * 60_000;
        assert!(list.get(&id).is_some_and(|routine| routine.is_due(due_at)));

        assert!(list.pause(&id, JAN_1_2026_10_00 + 60_000));
        let paused = list.get(&id).expect("仍在");
        assert!(paused.enabled, "暂停不改启用开关");
        assert!(paused.paused);
        assert_eq!(paused.next_run_ms(due_at), None);
        assert!(!paused.is_due(due_at), "暂停的任务不到期");
        assert!(
            !list.pause(&id, JAN_1_2026_10_00 + 120_000),
            "重复暂停返回 false"
        );
        assert!(!list.set_paused(&id, true, JAN_1_2026_10_00 + 120_000));

        assert!(list.resume(&id, JAN_1_2026_10_00 + 180_000));
        let resumed = list.get(&id).expect("仍在");
        assert!(!resumed.paused);
        assert!(resumed.enabled);
        assert!(resumed.is_due(due_at), "继续后按原计划恢复到期判断");
        assert!(
            !list.resume(&id, JAN_1_2026_10_00 + 240_000),
            "未暂停时继续返回 false"
        );
        assert!(!list.pause("missing", JAN_1_2026_10_00 + 240_000));

        // 停用与暂停互不覆盖。
        assert!(list.set_enabled(&id, false, JAN_1_2026_10_00 + 300_000));
        assert!(list.pause(&id, JAN_1_2026_10_00 + 360_000));
        assert!(!list.get(&id).is_some_and(Routine::is_active));
        assert!(list.set_enabled(&id, true, JAN_1_2026_10_00 + 420_000));
        assert!(
            list.get(&id).is_some_and(|routine| !routine.is_active()),
            "启用不改暂停"
        );
        assert!(list.resume(&id, JAN_1_2026_10_00 + 480_000));
        assert!(list.get(&id).is_some_and(Routine::is_active));
    }

    #[test]
    fn one_time_schedule_is_due_at_timestamp_and_fires_once() {
        let mut list = RoutineList::default();
        let at_ms = JAN_1_2026_10_00 + 15 * 60_000;
        let id = list
            .add(
                draft("一次性", "只跑一次", RoutineSchedule::At { at_ms }),
                JAN_1_2026_10_00,
            )
            .expect("新增成功");
        let routine = list.get(&id).expect("新增后能取到");
        assert_eq!(
            routine.schedule.kind(),
            RoutineScheduleKind::At,
            "一次性触发方式可识别"
        );
        assert_eq!(routine.next_run_ms(JAN_1_2026_10_00), Some(at_ms));
        assert!(!routine.is_due(at_ms - 1));
        assert!(routine.is_due(at_ms));
        assert!(routine.is_due(at_ms + 60_000), "错过时间点在补跑前仍到期");

        // 启动失败：记录失败历史，但保持启用且仍到期，等待下一次重试。
        assert!(list.record_failure(&id, at_ms, "  引擎不可用  "));
        let failed = list.get(&id).expect("仍在");
        assert!(failed.enabled, "失败不关闭一次性任务");
        assert!(failed.last_run_ms.is_none());
        assert!(failed.is_due(at_ms + 60_000));
        let failed_run = failed.runs.last().expect("失败记录已写入");
        assert_eq!(failed_run.status, RoutineRunStatus::Failed);
        assert_eq!(failed_run.error.as_deref(), Some("引擎不可用"));
        assert_eq!(failed_run.started_at_ms, at_ms);
        assert_eq!(failed_run.finished_at_ms, at_ms);

        // 启动成功：写 last_run 与成功历史，并停用（火一次）。
        assert!(list.record_success(&id, at_ms + 90_000, Some("s-1".to_string())));
        let fired = list.get(&id).expect("仍在");
        assert!(!fired.enabled, "一次性任务成功后自动停用");
        assert_eq!(fired.last_run_ms, Some(at_ms + 90_000));
        assert_eq!(fired.next_run_ms(at_ms + 120_000), None);
        assert!(!fired.is_due(at_ms + 120_000));
        assert_eq!(fired.runs.len(), 2);
        let last = fired.runs.last().expect("成功记录已写入");
        assert_eq!(last.status, RoutineRunStatus::Succeeded);
        assert_eq!(last.session_id.as_deref(), Some("s-1"));
        assert!(last.error.is_none());

        // 手动重新启用同一个已运行过的时间点也不会再次触发。
        let mut re_enabled = fired.clone();
        re_enabled.enabled = true;
        assert_eq!(re_enabled.next_run_ms(at_ms + 120_000), None);
        assert!(!re_enabled.is_due(at_ms + 120_000));
    }

    #[test]
    fn next_run_preview_stays_consistent_with_is_due_for_all_schedules() {
        for schedule in [
            RoutineSchedule::Every { minutes: 15 },
            RoutineSchedule::Daily {
                time: "09:00".to_string(),
            },
            RoutineSchedule::At {
                at_ms: JAN_1_2026_10_00 + 7 * 60_000,
            },
        ] {
            for (last_run, created_at) in [
                (None, JAN_1_2026_10_00),
                (Some(JAN_1_2026_10_00), JAN_1_2026_10_00 - 3_600_000),
                (Some(JAN_1_2026_10_00 + 3_600_000), JAN_1_2026_10_00),
            ] {
                for (enabled, paused) in [(true, false), (true, true), (false, false)] {
                    let routine = Routine {
                        enabled,
                        paused,
                        schedule: schedule.clone(),
                        last_run_ms: last_run,
                        created_at_ms: created_at,
                        ..Routine::default()
                    };
                    for offset in [0, 1, 7 * 60_000, 15 * 60_000, 3 * 3_600_000] {
                        let now = JAN_1_2026_10_00 + offset;
                        let next = routine.next_run_ms(now);
                        assert_eq!(
                            routine.is_due(now),
                            next.is_some_and(|at| now >= at),
                            "预览与到期判断必须一致：{schedule:?} last={last_run:?} enabled={enabled} paused={paused} now={now}"
                        );
                        let once_already_fired = matches!(
                            schedule,
                            RoutineSchedule::At { at_ms }
                                if last_run.is_some_and(|last| last >= at_ms)
                        );
                        if enabled && !paused && !once_already_fired {
                            assert!(next.is_some(), "活跃任务必须有下一次运行预览");
                        } else if !enabled || paused {
                            assert!(next.is_none(), "停用或暂停任务不应有预览");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn run_history_is_capped_and_persisted_with_pause_and_once() -> TestResult {
        let dir = TempDir::new()?;
        let store = RoutineStore::new(dir.path());
        let mut list = RoutineList::default();
        let at_ms = JAN_1_2026_10_00 + 30 * 60_000;
        let id = list
            .add(
                draft("一次性", "只跑一次", RoutineSchedule::At { at_ms }),
                JAN_1_2026_10_00,
            )
            .expect("新增成功");
        list.pause(&id, JAN_1_2026_10_00 + 1_000);
        for index in 0..(ROUTINE_RUN_HISTORY_MAX + 5) {
            let at = JAN_1_2026_10_00 + index as i64 * 1_000;
            if index % 2 == 0 {
                assert!(list.record_success(&id, at, Some(format!("s-{index}"))));
            } else {
                assert!(list.record_failure(&id, at, &format!("失败 {index}")));
            }
        }
        let routine = list.get(&id).expect("仍在");
        assert_eq!(
            routine.runs.len(),
            ROUTINE_RUN_HISTORY_MAX,
            "历史按上限截断"
        );
        let oldest = routine.runs.first().expect("有历史");
        assert_eq!(
            oldest.finished_at_ms,
            JAN_1_2026_10_00 + 5_000,
            "丢弃最旧的记录，保留最新的"
        );

        // 暂停状态、一次性计划与历史都能 JSON 往返。
        store.save(&list)?;
        let loaded = store.read()?;
        assert_eq!(loaded, list);
        let loaded_routine = loaded.get(&id).expect("读回后仍在");
        assert!(loaded_routine.paused);
        assert_eq!(
            loaded_routine.schedule,
            RoutineSchedule::At { at_ms },
            "一次性计划原样读回"
        );
        assert_eq!(loaded_routine.runs.len(), ROUTINE_RUN_HISTORY_MAX);
        Ok(())
    }
}
