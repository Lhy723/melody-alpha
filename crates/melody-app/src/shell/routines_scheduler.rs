//! 定时任务的低频调度器。
//!
//! 壳层用一个 30 秒定时器驱动这里：每次醒来只做一次内存里的到期判断，
//! 没有忙等，空闲时 CPU 接近 0。到期任务由壳层交给工作台启动会话，并按
//! 启动结果写入运行历史与 `last_run_ms`：
//! - 启动成功：记录成功历史并推进 `last_run_ms`；一次性任务随后停用（只跑一次）；
//! - 启动失败：记录失败原因且不推进 `last_run_ms`，下一 tick 仍可重试。
//!
//! 暂停或停用的任务不会进入到期列表。

use std::time::Duration;

use melody_core::routines::{Routine, RoutineList};

/// 调度器检查间隔：30 秒。
pub const ROUTINE_TICK_INTERVAL: Duration = Duration::from_secs(30);

/// 每 4 个 tick（约 2 分钟）顺带刷新一次用量徽标，避免频繁打开 SQLite。
pub const USAGE_BADGE_REFRESH_TICKS: u32 = 4;

/// 启动失败且工作台未给出更具体原因时的默认说明。
pub const ROUTINE_LAUNCH_FAILED_ERROR: &str = "无法启动会话：没有活动工作区或引擎不可用";

/// 一次调度检查的计划：到期任务与是否刷新用量徽标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineTickPlan {
    /// 当前到期的启用且未暂停任务（按列表顺序）。
    pub due: Vec<Routine>,
    /// 是否顺带刷新侧栏用量徽标。
    pub refresh_usage_badge: bool,
}

/// 计算一次调度检查要做的事。
pub fn plan_tick(list: &RoutineList, now_ms: i64, tick: u32) -> RoutineTickPlan {
    RoutineTickPlan {
        due: list.due_routines(now_ms),
        refresh_usage_badge: tick.is_multiple_of(USAGE_BADGE_REFRESH_TICKS),
    }
}

/// 把一次 tick 的到期任务交给 `launch` 启动，并按结果写入运行历史；返回是否有记录变化。
///
/// 只有 `launch` 返回 `true`（提示词真的交给引擎）才更新 `last_run_ms` 并记录成功；
/// 一次性任务成功后会停用，不会在下一个 tick 重复触发。`launch` 返回 `false` 时
/// 追加一条失败记录（保留启用状态，便于下一次重试）。
///
/// 错过 2 次及以上计划的到期任务只补跑一次，历史里记为 `catch-up`；成功时以本次
/// `now_ms` 作为 `last_run_ms`，下一次运行随 `now_ms` 重新计算；失败不推进
/// `last_run_ms`，下一 tick 仍记为补跑重试（每个任务每 tick 最多一次补跑）。
pub fn record_launched(
    list: &mut RoutineList,
    due: &[Routine],
    now_ms: i64,
    mut launch: impl FnMut(&Routine) -> bool,
) -> bool {
    let mut recorded = false;
    for routine in due {
        let trigger = routine.due_trigger(now_ms);
        if launch(routine) {
            if list.record_success_with_trigger(&routine.id, now_ms, None, trigger) {
                recorded = true;
            }
        } else if list.record_failure_with_trigger(
            &routine.id,
            now_ms,
            ROUTINE_LAUNCH_FAILED_ERROR,
            trigger,
        ) {
            recorded = true;
        }
    }
    recorded
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use melody_core::routines::{
        Routine, RoutineList, RoutineRunStatus, RoutineRunTrigger, RoutineSchedule,
        ROUTINE_RUN_HISTORY_MAX,
    };

    use super::{
        plan_tick, record_launched, ROUTINE_LAUNCH_FAILED_ERROR, USAGE_BADGE_REFRESH_TICKS,
    };

    #[test]
    fn plan_tick_forwards_due_routines_and_refreshes_usage_on_cadence() {
        let now = 1_767_225_600_000;
        let list = RoutineList {
            routines: vec![
                Routine {
                    id: "r-due".to_string(),
                    name: "到期".to_string(),
                    prompt: "提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    enabled: true,
                    paused: false,
                    last_run_ms: None,
                    created_at_ms: now - 10 * 60_000,
                    updated_at_ms: now - 10 * 60_000,
                    ..Routine::default()
                },
                Routine {
                    id: "r-off".to_string(),
                    name: "停用".to_string(),
                    prompt: "提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    enabled: false,
                    paused: false,
                    last_run_ms: None,
                    created_at_ms: now - 10 * 60_000,
                    updated_at_ms: now - 10 * 60_000,
                    ..Routine::default()
                },
                Routine {
                    id: "r-paused".to_string(),
                    name: "已暂停".to_string(),
                    prompt: "提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    enabled: true,
                    paused: true,
                    last_run_ms: None,
                    created_at_ms: now - 10 * 60_000,
                    updated_at_ms: now - 10 * 60_000,
                    ..Routine::default()
                },
                Routine {
                    id: "r-once".to_string(),
                    name: "一次性".to_string(),
                    prompt: "提示词".to_string(),
                    schedule: RoutineSchedule::At { at_ms: now - 1_000 },
                    enabled: true,
                    paused: false,
                    last_run_ms: None,
                    created_at_ms: now - 10 * 60_000,
                    updated_at_ms: now - 10 * 60_000,
                    ..Routine::default()
                },
            ],
            ..RoutineList::default()
        };

        let first = plan_tick(&list, now, 1);
        assert_eq!(
            first
                .due
                .iter()
                .map(|routine| routine.id.as_str())
                .collect::<Vec<_>>(),
            vec!["r-due", "r-once"],
            "停用与暂停的任务不进入调度"
        );
        assert!(!first.refresh_usage_badge);

        let refresh = plan_tick(&list, now, USAGE_BADGE_REFRESH_TICKS);
        assert!(refresh.refresh_usage_badge);
    }

    #[test]
    fn one_time_routine_records_success_and_fires_only_once() {
        let now = 1_767_225_600_000;
        let mut list = RoutineList::default();
        let id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "一次性".to_string(),
                    prompt: "只跑一次".to_string(),
                    schedule: RoutineSchedule::At { at_ms: now - 1_000 },
                    agent_preset: "codex".to_string(),
                    bot_name: None,
                },
                now - 10 * 60_000,
            )
            .expect("新增成功");
        let due = list.due_routines(now);
        assert_eq!(due.len(), 1);

        let recorded = record_launched(&mut list, &due, now, |_| true);
        assert!(recorded, "成功启动应写入记录");
        let routine = list.get(&id).expect("仍在");
        assert!(!routine.enabled, "一次性任务成功运行后自动停用");
        assert_eq!(routine.last_run_ms, Some(now));
        assert_eq!(routine.runs.len(), 1);
        assert_eq!(routine.runs[0].status, RoutineRunStatus::Succeeded);
        assert_eq!(routine.runs[0].started_at_ms, now);
        assert_eq!(routine.runs[0].finished_at_ms, now);
        assert!(routine.runs[0].error.is_none());

        assert!(list.due_routines(now + 30_000).is_empty(), "不会再次到期");
        assert!(
            !record_launched(&mut list, &[], now + 30_000, |_| true),
            "没有到期任务时无记录变化"
        );
        assert_eq!(list.get(&id).map(|routine| routine.runs.len()), Some(1));
    }

    #[test]
    fn launch_failure_records_error_and_keeps_routine_due_for_retry() {
        let now = 1_767_225_600_000;
        let mut list = RoutineList::default();
        let id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "一次性".to_string(),
                    prompt: "只跑一次".to_string(),
                    schedule: RoutineSchedule::At { at_ms: now - 1_000 },
                    agent_preset: "codex".to_string(),
                    bot_name: None,
                },
                now - 10 * 60_000,
            )
            .expect("新增成功");

        let due = list.due_routines(now);
        let recorded = record_launched(&mut list, &due, now, |_| false);
        assert!(recorded, "失败也应写入运行历史");
        let routine = list.get(&id).expect("仍在");
        assert!(routine.enabled, "失败不关闭任务");
        assert_eq!(routine.last_run_ms, None, "失败不推进 last_run_ms");
        assert_eq!(routine.runs.len(), 1);
        assert_eq!(routine.runs[0].status, RoutineRunStatus::Failed);
        assert_eq!(
            routine.runs[0].error.as_deref(),
            Some(ROUTINE_LAUNCH_FAILED_ERROR)
        );
        assert!(routine.is_due(now + 30_000), "下一 tick 仍可重试");

        // 重试成功：追加成功记录并停用，历史保持新旧顺序且受上限约束。
        for step in 1..=(ROUTINE_RUN_HISTORY_MAX as i64 + 2) {
            let due = list.due_routines(now + step * 1_000);
            record_launched(&mut list, &due, now + step * 1_000, |_| {
                step == ROUTINE_RUN_HISTORY_MAX as i64 + 2
            });
        }
        let routine = list.get(&id).expect("仍在");
        assert!(!routine.enabled);
        assert_eq!(
            routine.runs.len(),
            ROUTINE_RUN_HISTORY_MAX,
            "历史按上限截断"
        );
        assert_eq!(
            routine.runs.last().map(|run| run.status),
            Some(RoutineRunStatus::Succeeded)
        );
    }

    #[test]
    fn paused_routine_is_not_launched_and_resume_restores_due() {
        let now = 1_767_225_600_000;
        let mut list = RoutineList::default();
        let id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "间隔".to_string(),
                    prompt: "提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    agent_preset: "codex".to_string(),
                    bot_name: None,
                },
                now - 10 * 60_000,
            )
            .expect("新增成功");
        assert!(list.pause(&id, now));
        assert!(
            plan_tick(&list, now, 1).due.is_empty(),
            "暂停任务不进入调度"
        );

        assert!(list.resume(&id, now + 1_000));
        let due = plan_tick(&list, now + 30_000, 1).due;
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, id);
    }

    #[test]
    fn scheduled_on_time_run_is_marked_scheduled() {
        let now = 1_767_225_600_000;
        let mut list = RoutineList::default();
        let id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "间隔".to_string(),
                    prompt: "提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    agent_preset: "codex".to_string(),
                    bot_name: None,
                },
                now - 5 * 60_000,
            )
            .expect("新增成功");
        let due = list.due_routines(now);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].missed_occurrences(now), 1, "只错过本次计划");
        assert!(record_launched(&mut list, &due, now, |_| true));
        let routine = list.get(&id).expect("仍在");
        assert_eq!(routine.runs.len(), 1);
        assert_eq!(routine.runs[0].trigger, RoutineRunTrigger::Scheduled);
        assert_eq!(routine.next_run_ms(now), Some(now + 5 * 60_000));
    }

    #[test]
    fn catch_up_runs_once_per_tick_and_advances_next_run_from_now() {
        use std::cell::Cell;

        let now = 1_767_225_600_000;
        let mut list = RoutineList::default();
        let every_id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "间隔".to_string(),
                    prompt: "每 15 分钟".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 15 },
                    agent_preset: "codex".to_string(),
                    bot_name: None,
                },
                now - 5 * 3_600_000,
            )
            .expect("新增间隔任务");
        let daily_id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "每日".to_string(),
                    prompt: "每天九点".to_string(),
                    schedule: RoutineSchedule::Daily {
                        time: "09:00".to_string(),
                        timezone_offset_minutes: Some(480),
                    },
                    agent_preset: "codex".to_string(),
                    bot_name: None,
                },
                now - 3 * 86_400_000,
            )
            .expect("新增每日任务");

        let due = plan_tick(&list, now, 1).due;
        assert_eq!(due.len(), 2);
        assert!(due
            .iter()
            .all(|routine| routine.due_trigger(now) == RoutineRunTrigger::CatchUp));

        let launches = Cell::new(0);
        let recorded = record_launched(&mut list, &due, now, |_| {
            launches.set(launches.get() + 1);
            true
        });
        assert!(recorded);
        assert_eq!(launches.get(), 2, "每个任务每 tick 只补跑一次");

        let every = list.get(&every_id).expect("间隔任务仍在");
        assert_eq!(every.runs.len(), 1, "多次错过只记一条补跑历史");
        assert_eq!(every.runs[0].trigger, RoutineRunTrigger::CatchUp);
        assert_eq!(every.last_run_ms, Some(now));
        assert_eq!(
            every.next_run_ms(now),
            Some(now + 15 * 60_000),
            "补跑后下一次从当前时间重新计算"
        );
        assert!(!every.is_due(now + 14 * 60_000));

        let daily = list.get(&daily_id).expect("每日任务仍在");
        assert_eq!(daily.runs.len(), 1, "每日任务同样只补跑一次");
        assert_eq!(daily.runs[0].trigger, RoutineRunTrigger::CatchUp);
        assert_eq!(daily.last_run_ms, Some(now));
        let next = daily.next_run_ms(now).expect("仍有下一次运行");
        assert!(next > now, "补跑后的下一次运行必须晚于当前时间");
        assert!(!daily.is_due(now));

        assert!(
            plan_tick(&list, now + 30_000, 2).due.is_empty(),
            "下一个 tick 不会重复补跑"
        );
    }

    #[test]
    fn catch_up_failure_keeps_catch_up_trigger_and_retries_next_tick() {
        let now = 1_767_225_600_000;
        let mut list = RoutineList::default();
        let id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "间隔".to_string(),
                    prompt: "提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 10 },
                    agent_preset: "codex".to_string(),
                    bot_name: None,
                },
                now - 3 * 3_600_000,
            )
            .expect("新增成功");
        let due = plan_tick(&list, now, 1).due;
        assert!(record_launched(&mut list, &due, now, |_| false));
        let routine = list.get(&id).expect("仍在");
        assert_eq!(routine.runs.len(), 1);
        assert_eq!(routine.runs[0].status, RoutineRunStatus::Failed);
        assert_eq!(routine.runs[0].trigger, RoutineRunTrigger::CatchUp);
        assert_eq!(routine.last_run_ms, None, "失败不推进 last_run_ms");
        assert!(routine.is_due(now + 30_000));

        let due = plan_tick(&list, now + 30_000, 2).due;
        assert_eq!(due.len(), 1);
        assert!(record_launched(&mut list, &due, now + 30_000, |_| true));
        let routine = list.get(&id).expect("仍在");
        assert_eq!(routine.runs.len(), 2);
        assert_eq!(routine.runs[1].trigger, RoutineRunTrigger::CatchUp);
        assert_eq!(routine.runs[1].status, RoutineRunStatus::Succeeded);
        assert_eq!(routine.last_run_ms, Some(now + 30_000));
        assert_eq!(
            routine.next_run_ms(now + 30_000),
            Some(now + 30_000 + 10 * 60_000)
        );
        assert!(plan_tick(&list, now + 60_000, 3).due.is_empty());
    }

    #[test]
    fn launch_carries_resolved_bot_preset_and_combined_prompt() {
        use melody_core::config::SidebarNavSettings;

        let now = 1_767_225_600_000;
        let mut nav = SidebarNavSettings::default();
        let bot = nav.add_bot();
        nav.set_bot_agent_preset(&bot, "codex");
        nav.set_bot_starter_prompt(&bot, "先读 README");

        let mut list = RoutineList::default();
        let bound_id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "绑定 Bot".to_string(),
                    prompt: "总结今天的改动".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    agent_preset: "claude-code".to_string(),
                    bot_name: Some(bot.clone()),
                },
                now - 10 * 60_000,
            )
            .expect("新增绑定 Bot 的任务");
        let unbound_id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "未绑定".to_string(),
                    prompt: "只发任务提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    agent_preset: "claude-code".to_string(),
                    bot_name: None,
                },
                now - 10 * 60_000,
            )
            .expect("新增未绑定任务");
        let missing_id = list
            .add(
                melody_core::routines::RoutineDraft {
                    name: "失联 Bot".to_string(),
                    prompt: "回退提示词".to_string(),
                    schedule: RoutineSchedule::Every { minutes: 5 },
                    agent_preset: "gemini".to_string(),
                    bot_name: Some("Ghost".to_string()),
                },
                now - 10 * 60_000,
            )
            .expect("新增失联 Bot 任务");

        let due = plan_tick(&list, now, 1).due;
        assert_eq!(due.len(), 3);
        let mut launched: Vec<(String, String, String)> = Vec::new();
        let recorded = record_launched(&mut list, &due, now, |routine| {
            let launch = routine.resolve_launch(&nav);
            launched.push((routine.id.clone(), launch.agent_preset, launch.prompt));
            true
        });
        assert!(recorded);
        assert_eq!(launched.len(), 3);

        let bound = launched
            .iter()
            .find(|(id, _, _)| id == &bound_id)
            .expect("绑定任务已启动");
        assert_eq!(bound.1, "codex", "绑定任务使用 Bot 的 Agent 预设");
        assert_eq!(
            bound.2, "先读 README\n\n总结今天的改动",
            "绑定任务把 Bot 开场提示词放在任务提示词之前"
        );

        let unbound = launched
            .iter()
            .find(|(id, _, _)| id == &unbound_id)
            .expect("未绑定任务已启动");
        assert_eq!(unbound.1, "claude-code", "未绑定任务保持原有预设");
        assert_eq!(unbound.2, "只发任务提示词");

        let missing = launched
            .iter()
            .find(|(id, _, _)| id == &missing_id)
            .expect("失联 Bot 任务已启动");
        assert_eq!(missing.1, "gemini", "Bot 不存在时回退任务自身预设");
        assert_eq!(missing.2, "回退提示词");
    }
}
