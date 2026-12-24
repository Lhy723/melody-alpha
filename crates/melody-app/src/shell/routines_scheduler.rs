//! 定时任务的低频调度器。
//!
//! 壳层用一个 30 秒定时器驱动这里：每次醒来只做一次内存里的到期判断，
//! 没有忙等，空闲时 CPU 接近 0。到期任务由壳层交给工作台启动会话并记录
//! `last_run_ms`，因此同一任务不会在下一个 tick 重复触发。

use std::time::Duration;

use melody_core::routines::{Routine, RoutineList};

/// 调度器检查间隔：30 秒。
pub const ROUTINE_TICK_INTERVAL: Duration = Duration::from_secs(30);

/// 每 4 个 tick（约 2 分钟）顺带刷新一次用量徽标，避免频繁打开 SQLite。
pub const USAGE_BADGE_REFRESH_TICKS: u32 = 4;

/// 一次调度检查的计划：到期任务与是否刷新用量徽标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineTickPlan {
    /// 当前到期的启用任务（按列表顺序）。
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

/// 把一次 tick 里成功启动的到期任务记入 `last_run_ms`；返回是否有记录变化。
///
/// 只有 `launch` 返回 `true`（提示词真的交给引擎）才记录，避免启动失败时
/// 假装已经运行过；记录后同一任务在下一个间隔前不会再次到期。
pub fn record_launched(
    list: &mut RoutineList,
    due: &[Routine],
    now_ms: i64,
    mut launch: impl FnMut(&Routine) -> bool,
) -> bool {
    let mut recorded = false;
    for routine in due {
        if launch(routine) && list.record_run(&routine.id, now_ms) {
            recorded = true;
        }
    }
    recorded
}

#[cfg(test)]
mod tests {
    use melody_core::routines::{Routine, RoutineList, RoutineSchedule};

    use super::{plan_tick, USAGE_BADGE_REFRESH_TICKS};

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
            vec!["r-due"]
        );
        assert!(!first.refresh_usage_badge);

        let refresh = plan_tick(&list, now, USAGE_BADGE_REFRESH_TICKS);
        assert!(refresh.refresh_usage_badge);
    }
}
