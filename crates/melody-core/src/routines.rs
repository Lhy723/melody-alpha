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
}

impl RoutineSchedule {
    /// 触发方式的大类。
    pub fn kind(&self) -> RoutineScheduleKind {
        match self {
            Self::Every { .. } => RoutineScheduleKind::Every,
            Self::Daily { .. } => RoutineScheduleKind::Daily,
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
    /// 是否启用。
    pub enabled: bool,
    /// 上次运行时间（毫秒时间戳）；尚未运行过为 `None`。
    pub last_run_ms: Option<i64>,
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
            last_run_ms: None,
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
        self.created_at_ms = self.created_at_ms.max(0);
        self.updated_at_ms = self.updated_at_ms.max(0);
    }

    /// 下一次计划运行时间（毫秒时间戳）；停用时返回 `None`。
    ///
    /// - 间隔任务：从上次运行（或当前时间）起算；已经错过则从当前时间重新起算。
    /// - 每日任务：严格晚于 `now_ms` 的下一个 `HH:MM`（UTC）。
    pub fn next_run_ms(&self, now_ms: i64) -> Option<i64> {
        if !self.enabled {
            return None;
        }
        match &self.schedule {
            RoutineSchedule::Every { minutes } => {
                let interval = i64::from(*minutes) * 60_000;
                let base = self
                    .last_run_ms
                    .filter(|&last| last <= now_ms)
                    .unwrap_or(now_ms);
                let candidate = base.saturating_add(interval);
                Some(if candidate > now_ms {
                    candidate
                } else {
                    now_ms.saturating_add(interval)
                })
            }
            RoutineSchedule::Daily { time } => {
                let (hour, minute) = parse_daily_time(time)
                    .and_then(|normalized| {
                        let (h, m) = normalized.split_once(':')?;
                        Some((h.parse::<i64>().ok()?, m.parse::<i64>().ok()?))
                    })
                    .unwrap_or((9, 0));
                let target_tod = (hour * 60 + minute) * 60_000;
                let day = now_ms.div_euclid(DAY_MS);
                let tod = now_ms.rem_euclid(DAY_MS);
                let day_start = if target_tod > tod { day } else { day + 1 };
                Some(day_start * DAY_MS + target_tod)
            }
        }
    }

    /// 在 `now_ms` 是否到期。
    ///
    /// - 停用任务永不到期；
    /// - 间隔任务从上次运行（从未运行过则从创建时间）起算，满一个间隔即到期；
    /// - 每日任务在当天（UTC）的计划时间已过、且上次运行早于该时间时到期；
    ///   创建时间晚于该次计划时间时不补跑。
    pub fn is_due(&self, now_ms: i64) -> bool {
        if !self.enabled {
            return false;
        }
        let now_ms = now_ms.max(0);
        match &self.schedule {
            RoutineSchedule::Every { minutes } => {
                let interval = i64::from(*minutes) * 60_000;
                let baseline = self.last_run_ms.unwrap_or(self.created_at_ms).max(0);
                now_ms >= baseline.saturating_add(interval)
            }
            RoutineSchedule::Daily { time } => {
                let (hour, minute) = parse_daily_time(time)
                    .and_then(|normalized| {
                        let (h, m) = normalized.split_once(':')?;
                        Some((h.parse::<i64>().ok()?, m.parse::<i64>().ok()?))
                    })
                    .unwrap_or((9, 0));
                let target_tod = (hour * 60 + minute) * 60_000;
                let day = now_ms.div_euclid(DAY_MS);
                let tod = now_ms.rem_euclid(DAY_MS);
                let latest = if tod >= target_tod {
                    day * DAY_MS + target_tod
                } else {
                    (day - 1) * DAY_MS + target_tod
                };
                latest > self.created_at_ms.max(0)
                    && self.last_run_ms.is_none_or(|last| last < latest)
            }
        }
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
            last_run_ms: None,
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
            last_run_ms: existing.last_run_ms,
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

    /// 删除任务；任务不存在时返回 `false`。
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.routines.len();
        self.routines.retain(|routine| routine.id != id);
        self.routines.len() != before
    }

    /// 记录一次运行时间（调度执行接入后使用）。
    pub fn record_run(&mut self, id: &str, at_ms: i64) -> bool {
        let Some(routine) = self.routines.iter_mut().find(|routine| routine.id == id) else {
            return false;
        };
        let at_ms = at_ms.max(0);
        routine.last_run_ms = Some(at_ms);
        routine.updated_at_ms = at_ms;
        true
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
                    last_run_ms: Some(-5),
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
                    last_run_ms: None,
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
                    last_run_ms: None,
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
    fn next_run_for_every_uses_last_run_when_recent() {
        let mut routine = Routine {
            enabled: true,
            schedule: RoutineSchedule::Every { minutes: 30 },
            ..Routine::default()
        };
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026_10_00 + 30 * 60_000),
            "没有运行记录时从现在起算"
        );

        routine.last_run_ms = Some(JAN_1_2026_10_00 - 10 * 60_000);
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026_10_00 + 20 * 60_000),
            "上次运行仍在间隔内时从上次起算"
        );

        routine.last_run_ms = Some(JAN_1_2026_10_00 - 90 * 60_000);
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026_10_00 + 30 * 60_000),
            "已经错过时从现在重新起算"
        );

        routine.enabled = false;
        assert_eq!(routine.next_run_ms(JAN_1_2026_10_00), None);
    }

    #[test]
    fn next_run_for_daily_rolls_to_next_day() {
        let mut routine = Routine {
            enabled: true,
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

        routine.schedule = RoutineSchedule::Daily {
            time: "09:00".to_string(),
        };
        assert_eq!(
            routine.next_run_ms(JAN_1_2026_10_00),
            Some(JAN_1_2026 + DAY_MS + 9 * 3_600_000),
            "当天已过点时落到次日"
        );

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
}
