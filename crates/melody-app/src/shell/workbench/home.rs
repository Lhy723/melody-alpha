//! Kettu 风格首页的状态：问候语文案、档位、入场代次与各段动效代次。
//!
//! 布局在 [`super::home_composer`]；「继续会话」Pickup 在
//! [`super::home_pickup`]、StarLine 在 [`super::home_starline`]、拖拽覆盖层在
//! [`super::home_drop`]。这里只放状态与文案，改布局不会牵动它。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::SharedString;

use crate::motion::{FoldTransition, DURATION_BASE};

use super::store::WorkspaceNode;

/// 首页问候语：Kettu 把「你好，我是 …」放在内容列的正上方。
pub(super) const HOME_GREETING: &str = "你好，我是 Melody";

/// 首页问候语里的名字：Kettu 用账户名，Melody 固定用产品名。
const GREETING_NAME: &str = "Melody";
/// 超过一周没开新会话，问候语换成「好久不见」。
const BACK_AFTER_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// 首页离开过渡里标题上移、胶囊下移的距离（Kettu `translateY(∓8px)`）。
pub(super) const LEAVING_OFFSET: f32 = 8.0;

/// 一天里的时段（Kettu `greetingPeriod`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GreetingPeriod {
    Morning,
    Afternoon,
    Evening,
    Late,
}

impl GreetingPeriod {
    fn key(self) -> &'static str {
        match self {
            Self::Morning => "morning",
            Self::Afternoon => "afternoon",
            Self::Evening => "evening",
            Self::Late => "late",
        }
    }
}

/// 问候语按什么挑：时段，或被特殊时刻替换（Kettu `greetingMoment`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GreetingMoment {
    Morning,
    Afternoon,
    Evening,
    Late,
    First,
    Back,
    Monday,
    Friday,
    Weekend,
}

impl GreetingMoment {
    fn key(self) -> &'static str {
        match self {
            Self::Morning => "morning",
            Self::Afternoon => "afternoon",
            Self::Evening => "evening",
            Self::Late => "late",
            Self::First => "first",
            Self::Back => "back",
            Self::Monday => "monday",
            Self::Friday => "friday",
            Self::Weekend => "weekend",
        }
    }
}

/// 本地时间落在哪个时段：5–12 早上、12–18 下午、18–23 晚上，其余深夜。
pub(super) fn greeting_period(hour: u32) -> GreetingPeriod {
    match hour {
        5..=11 => GreetingPeriod::Morning,
        12..=17 => GreetingPeriod::Afternoon,
        18..=22 => GreetingPeriod::Evening,
        _ => GreetingPeriod::Late,
    }
}

/// 此刻该用哪一句问候：先看是否从未开过会话、是否一周没来，再看深夜、
/// 周一早上、周五下午、周末，最后回落到时段（Kettu `greetingMoment`）。
///
/// `weekday` 以周日为 0（与 JS `getDay()` 一致）。
pub(super) fn greeting_moment(
    now_ms: i64,
    last_started_ms: Option<i64>,
    hour: u32,
    weekday: u32,
) -> GreetingMoment {
    let Some(last_started) = last_started_ms else {
        return GreetingMoment::First;
    };
    if now_ms.saturating_sub(last_started) >= BACK_AFTER_MS {
        return GreetingMoment::Back;
    }
    let period = greeting_period(hour);
    if period == GreetingPeriod::Late {
        return GreetingMoment::Late;
    }
    match (weekday, period) {
        (1, GreetingPeriod::Morning) => GreetingMoment::Monday,
        (5, GreetingPeriod::Afternoon) => GreetingMoment::Friday,
        (0 | 6, _) => GreetingMoment::Weekend,
        (_, GreetingPeriod::Morning) => GreetingMoment::Morning,
        (_, GreetingPeriod::Afternoon) => GreetingMoment::Afternoon,
        (_, GreetingPeriod::Evening) => GreetingMoment::Evening,
        (_, GreetingPeriod::Late) => GreetingMoment::Late,
    }
}

/// 最近一次由用户新建会话的时间（毫秒）；没有会话时为 `None`。
pub(super) fn last_started_at(nodes: &[WorkspaceNode]) -> Option<i64> {
    nodes
        .iter()
        .flat_map(|node| node.sessions.iter())
        .map(|session| session.created_at)
        .max()
}

/// 本地时区相对 UTC 的秒数（含夏令时），进程内只取一次。
pub(super) fn local_utc_offset_seconds() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        #[cfg(unix)]
        {
            if let Ok(output) = std::process::Command::new("date").arg("+%z").output() {
                if output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout);
                    if let Some(offset) = parse_utc_offset(text.trim()) {
                        return offset;
                    }
                }
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if let Ok(output) = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    "[TimeZoneInfo]::Local.GetUtcOffset([DateTime]::Now).TotalSeconds",
                ])
                .creation_flags(0x0800_0000)
                .output()
            {
                if output.status.success() {
                    if let Ok(seconds) = String::from_utf8_lossy(&output.stdout)
                        .trim()
                        .parse::<i64>()
                    {
                        return seconds;
                    }
                }
            }
        }
        0
    })
}

/// 解析 `date +%z` 的 `+HHMM` / `-HHMM`（也接受 `+HH:MM`）。
#[cfg(any(unix, test))]
fn parse_utc_offset(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let sign = match bytes.first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits: String = text[1..].chars().filter(|ch| *ch != ':').collect();
    if digits.len() != 4 || !digits.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let hours: i64 = digits[..2].parse().ok()?;
    let minutes: i64 = digits[2..].parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 3600 + minutes * 60))
}

/// 给定 UTC 毫秒时间戳，返回本地 `(小时, 星期几)`；星期几以周日为 0。
pub(super) fn local_hour_weekday(now_ms: i64) -> (u32, u32) {
    let local_seconds = now_ms.div_euclid(1000) + local_utc_offset_seconds();
    let hour = local_seconds.div_euclid(3600).rem_euclid(24) as u32;
    let days = local_seconds.div_euclid(86_400);
    // 1970-01-01 是周四（4）。
    let weekday = (days + 4).rem_euclid(7) as u32;
    (hour, weekday)
}

fn greeting_hello(period: GreetingPeriod) -> &'static str {
    match period {
        GreetingPeriod::Morning => "早上好",
        GreetingPeriod::Afternoon => "下午好",
        GreetingPeriod::Evening => "晚上好",
        GreetingPeriod::Late => "夜深了",
    }
}

fn greeting_period_lines(period: GreetingPeriod) -> [&'static str; 2] {
    match period {
        GreetingPeriod::Morning => ["今天从哪儿开始？", "先做哪件事？"],
        GreetingPeriod::Afternoon => ["接着做点什么？", "适合啃块硬骨头"],
        GreetingPeriod::Evening => ["还有要收尾的吗？", "今天辛苦了"],
        GreetingPeriod::Late => ["慢慢来", "做完这件就休息"],
    }
}

fn greeting_moment_lines(moment: GreetingMoment) -> [&'static str; 2] {
    match moment {
        GreetingMoment::Monday => ["新的一周，先做什么？", "周一，慢慢进入状态"],
        GreetingMoment::Friday => ["周五了，收个尾", "这周辛苦了"],
        GreetingMoment::Weekend => ["周末也在忙？", "周末，做点轻松的"],
        _ => ["", ""],
    }
}

/// 某个时刻可选的问候句（Kettu `new-session.tsx` 的 `lines` 组合）。
fn greeting_lines(moment: GreetingMoment, period: GreetingPeriod) -> Vec<String> {
    match moment {
        GreetingMoment::First => vec![HOME_GREETING.to_string()],
        GreetingMoment::Back => vec![format!("好久不见，{GREETING_NAME}")],
        GreetingMoment::Monday | GreetingMoment::Friday | GreetingMoment::Weekend => {
            greeting_moment_lines(moment)
                .into_iter()
                .map(str::to_string)
                .collect()
        }
        GreetingMoment::Morning
        | GreetingMoment::Afternoon
        | GreetingMoment::Evening
        | GreetingMoment::Late => {
            let mut lines = vec![format!("{}，{}", greeting_hello(period), GREETING_NAME)];
            lines.extend(
                greeting_period_lines(period)
                    .into_iter()
                    .map(str::to_string),
            );
            lines
        }
    }
}

/// 从 `count` 句里挑一句，避开上一次给同一个 key 看过的那句（Kettu `pickLine`）。
fn pick_line_index(last: Option<usize>, count: usize, roll: f32) -> usize {
    if count == 0 {
        return 0;
    }
    let roll = roll.clamp(0.0, 0.999_999);
    let skip = last.filter(|index| *index < count && count > 1);
    match skip {
        Some(skip) => {
            let index = (roll * (count - 1) as f32) as usize;
            if index >= skip {
                index + 1
            } else {
                index
            }
        }
        None => (roll * count as f32) as usize,
    }
}

/// 底栏的档位开关。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HomeMode {
    /// 普通对话：首条消息直接交给 ACP 引擎。
    #[default]
    Chat,
    /// 工作流：Kettu 里是任务编排入口；首页显示工作流发起卡，按步骤顺序执行。
    Workflow,
}

impl HomeMode {
    /// 段控上的文字。
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Chat => "对话",
            Self::Workflow => "工作流",
        }
    }
}

/// 下拉选项的类别：模型 / 模式 / 思考强度各自独立推进形态代次。
///
/// 共用同一个代次会让改模式时模型胶囊也跟着重播形态过渡；按类别分开后只有
/// 真正变化的那个胶囊重播。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OptionChip {
    Model,
    Mode,
    Effort,
}

impl OptionChip {
    fn index(self) -> usize {
        match self {
            Self::Model => 0,
            Self::Mode => 1,
            Self::Effort => 2,
        }
    }
}

/// 首页状态：档位、入场代次、Pickup 折叠、焦点脉冲与下拉形态代次。
pub(super) struct HomeState {
    mode: HomeMode,
    /// 档位切换代次：只有真的切换档位时才自增，避免首页首次挂载时滑块从另一侧误滑。
    mode_seq: u64,
    /// 入场代次：换一个首页草稿会话时自增，问候语、胶囊、输入卡与底栏重新入场，
    /// StarLine 星标也随之重播一轮。
    generation: u64,
    /// 上一次进入的会话 id。
    session: Option<SharedString>,
    /// Pickup 是否收起：只影响折叠高度，数据源始终来自工作台会话树。
    pickup_collapsed: bool,
    /// Pickup 折叠状态机（Kettu `glideFold`：320ms 高度 + 180ms 内容透明度）。
    pickup_fold: FoldTransition,
    /// 上次渲染时的 Pickup 行数：行数变了按新高度重建折叠状态机。
    pickup_rows: usize,
    /// 焦点提示代次：首页输入框重新获得焦点时自增，焦点环脉冲重播一轮（650ms）。
    focus_pulse_seq: u64,
    /// 下拉选项形态代次（按 [`OptionChip`] 分开）：对应胶囊被选中时自增，重播形态过渡。
    option_morph: [u64; 3],
    /// 文件拖到首页上方：覆盖层可见（拖拽事件驱动，离开或落下即复位）。
    drop_hover: bool,
    /// 首页工作流发起卡里选中的工作流 id（`None` 跟随配置里的上次选择）。
    workflow_selected: Option<SharedString>,
    /// 当前问候语对应的 key（`period:moment`）：key 没变就不重新挑句。
    greeting_key: Option<String>,
    /// 当前显示的问候句。
    greeting_line: String,
    /// 每个 key 上一次显示过的句下标：同一时刻再次出现时不重复同一句。
    greeting_last: HashMap<String, usize>,
    /// 挑句用的伪随机种子（xorshift 状态）。
    greeting_seed: u64,
    /// 首页离开过渡的起点（`None` 表示不在过渡中）。
    leaving: Option<Instant>,
    /// 离开过渡属于哪个会话：切走会话时不能把旧过渡带过去。
    leaving_session: Option<SharedString>,
    /// 离开过渡代次：每次开始过渡自增，动画 id 随之换新。
    leaving_generation: u64,
}

impl HomeState {
    pub(super) fn new() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self {
            mode: HomeMode::Chat,
            mode_seq: 0,
            generation: 0,
            session: None,
            pickup_collapsed: false,
            pickup_fold: FoldTransition::new(0.0, false),
            pickup_rows: 0,
            focus_pulse_seq: 0,
            option_morph: [0; 3],
            drop_hover: false,
            workflow_selected: None,
            greeting_key: None,
            greeting_line: HOME_GREETING.to_string(),
            greeting_last: HashMap::new(),
            greeting_seed: seed | 1,
            leaving: None,
            leaving_session: None,
            leaving_generation: 0,
        }
    }

    pub(super) fn mode(&self) -> HomeMode {
        self.mode
    }

    /// 切换档位；真的变了才返回 `true`（调用方据此重绘）。
    pub(super) fn select(&mut self, mode: HomeMode) -> bool {
        if self.mode == mode {
            return false;
        }
        self.mode = mode;
        self.mode_seq = self.mode_seq.wrapping_add(1);
        true
    }

    /// 当前档位切换代次（`0` 表示尚未切换过，滑块静止就位不播放误滑动画）。
    pub(super) fn mode_seq(&self) -> u64 {
        self.mode_seq
    }

    /// 进入某个首页会话。同一个会话重复进入不推进代次，普通重绘不会重播入场。
    pub(super) fn enter(&mut self, session_id: &str) {
        if self.session.as_deref() == Some(session_id) {
            return;
        }
        self.session = Some(SharedString::from(session_id.to_string()));
        self.generation = self.generation.wrapping_add(1);
        self.leaving = None;
        self.leaving_session = None;
    }

    /// 当前入场代次（拼动画 id 用）。
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// 当前该显示的问候句：同一 `period:moment` 内保持稳定，换时段 / 换时刻时
    /// 重新挑一句，并避开上一次给同一个 key 看过的句子。
    pub(super) fn greeting_line(
        &mut self,
        now_ms: i64,
        last_started_ms: Option<i64>,
        hour: u32,
        weekday: u32,
    ) -> &str {
        // 离开过渡期间冻结标题：首条消息落库后 `lastStarted` 会变，但淡出中的
        // 标题不该在 180ms 里换一句。
        if self.leaving.is_some() && self.greeting_key.is_some() {
            return &self.greeting_line;
        }
        let period = greeting_period(hour);
        let moment = greeting_moment(now_ms, last_started_ms, hour, weekday);
        let key = format!("{}:{}", period.key(), moment.key());
        if self.greeting_key.as_deref() != Some(key.as_str()) {
            let lines = greeting_lines(moment, period);
            let last = self.greeting_last.get(&key).copied();
            let roll = self.next_roll();
            let index = pick_line_index(last, lines.len(), roll);
            self.greeting_last.insert(key.clone(), index);
            self.greeting_line = lines
                .get(index)
                .cloned()
                .unwrap_or_else(|| HOME_GREETING.to_string());
            self.greeting_key = Some(key);
        }
        &self.greeting_line
    }

    fn next_roll(&mut self) -> f32 {
        self.greeting_seed = self
            .greeting_seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let bits = (self.greeting_seed >> 33) as u32;
        bits as f32 / (u32::MAX as f32 + 1.0)
    }

    /// 首条消息发出：开始 180ms 的首页离开过渡（减弱动态效果时直接切走）。
    pub(super) fn begin_leaving(&mut self, session_id: &str, now: Instant, reduce_motion: bool) {
        if reduce_motion {
            self.leaving = None;
            self.leaving_session = None;
            return;
        }
        self.leaving = Some(now);
        self.leaving_session = Some(SharedString::from(session_id.to_string()));
        self.leaving_generation = self.leaving_generation.wrapping_add(1);
    }

    /// 某个会话的离开过渡是否仍在 180ms 内。
    pub(super) fn leaving_active_for(&self, session_id: &str, now: Instant) -> bool {
        self.leaving_session.as_deref() == Some(session_id)
            && self
                .leaving
                .is_some_and(|started| now.saturating_duration_since(started) < DURATION_BASE)
    }

    /// 是否还有未结束的离开过渡（任意会话）。
    pub(super) fn has_leaving(&self) -> bool {
        self.leaving.is_some()
    }

    /// 离开过渡结束：下一次渲染切到对话流。
    pub(super) fn finish_leaving(&mut self) {
        self.leaving = None;
        self.leaving_session = None;
    }

    /// 当前离开过渡代次（拼动画 id 用）。
    pub(super) fn leaving_generation(&self) -> u64 {
        self.leaving_generation
    }

    /// Pickup 是否处于收起态。
    pub(super) fn pickup_collapsed(&self) -> bool {
        self.pickup_collapsed
    }

    /// 同步 Pickup 行数：行数变化时按新的主体展开高度重建折叠状态机并保持当前折叠档位。
    ///
    /// `expanded_height` 是 `wb-pickup-body`（只含行列表、不含标题行）的展开高度。
    pub(super) fn sync_pickup_rows(&mut self, rows: usize, expanded_height: f32) {
        if self.pickup_rows == rows {
            return;
        }
        self.pickup_rows = rows;
        self.pickup_fold = FoldTransition::new(expanded_height, self.pickup_collapsed);
    }

    /// 切换 Pickup 折叠；布局与数据都没变时也能安全重复调用。
    pub(super) fn toggle_pickup(&mut self, now: Instant, reduce_motion: bool) {
        self.pickup_collapsed = !self.pickup_collapsed;
        self.pickup_fold
            .set_collapsed(self.pickup_collapsed, now, reduce_motion);
    }

    /// 折叠状态机：是否需要保持挂载（展开中或渐出未结束）。
    ///
    /// 收起到位后调用方应卸载内容，避免空占布局与重绘。
    pub(super) fn pickup_fold(&self, now: Instant) -> (f32, f32, bool) {
        let height = self.pickup_fold.height_at(now);
        let opacity = self.pickup_fold.content_opacity(now);
        let mounted = !self.pickup_collapsed || self.pickup_fold.is_running(now);
        (height, opacity, mounted)
    }

    /// Pickup 折叠动画是否需要下一帧。
    pub(super) fn pickup_fold_running(&self, now: Instant) -> bool {
        self.pickup_fold.is_running(now)
    }

    /// 首页输入框重新获得焦点：推进焦点脉冲代次，让 650ms 焦点环脉冲重播一轮。
    pub(super) fn pulse_focus(&mut self) {
        self.focus_pulse_seq = self.focus_pulse_seq.wrapping_add(1);
    }

    /// 当前焦点脉冲代次。
    pub(super) fn focus_pulse_seq(&self) -> u64 {
        self.focus_pulse_seq
    }

    /// 某个下拉胶囊被选中：只推进它自己的形态代次，别的胶囊不跟着重播。
    pub(super) fn bump_option_morph(&mut self, chip: OptionChip) {
        let slot = &mut self.option_morph[chip.index()];
        *slot = slot.wrapping_add(1);
    }

    /// 某个下拉胶囊当前的形态代次。
    #[cfg(test)]
    pub(super) fn option_morph_seq(&self, chip: OptionChip) -> u64 {
        self.option_morph[chip.index()]
    }

    /// 首页上方是否有文件正在拖入（覆盖层可见）。
    pub(super) fn drop_hover(&self) -> bool {
        self.drop_hover
    }

    /// 设置拖拽悬停状态；真的变化时返回 `true`（调用方据此重绘）。
    pub(super) fn set_drop_hover(&mut self, hover: bool) -> bool {
        if self.drop_hover == hover {
            return false;
        }
        self.drop_hover = hover;
        true
    }

    /// 首页工作流发起卡当前选中的工作流 id。
    pub(super) fn workflow_selected(&self) -> Option<&str> {
        self.workflow_selected.as_deref()
    }

    /// 选中一条工作流；真的变化时返回 `true`。
    pub(super) fn select_workflow(&mut self, id: &str) -> bool {
        if self.workflow_selected.as_deref() == Some(id) {
            return false;
        }
        self.workflow_selected = Some(SharedString::from(id.to_string()));
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        greeting_lines, greeting_moment, greeting_period, parse_utc_offset, pick_line_index,
        GreetingMoment, GreetingPeriod, HomeMode, HomeState, OptionChip,
    };
    use crate::motion::DURATION_BASE;
    use crate::motion::DURATION_OPEN as PICKUP_FOLD_DURATION;

    #[test]
    fn entering_the_same_session_does_not_replay_the_entrance() {
        let mut home = HomeState::new();
        home.enter("a");
        let first = home.generation();
        home.enter("a");
        assert_eq!(home.generation(), first, "同一会话重绘不该重播入场");
        home.enter("b");
        assert_eq!(home.generation(), first + 1, "换会话应推进入场代次");
    }

    #[test]
    fn mode_switch_reports_only_real_changes() {
        let mut home = HomeState::new();
        assert_eq!(home.mode(), HomeMode::Chat);
        assert!(home.select(HomeMode::Workflow));
        assert!(!home.select(HomeMode::Workflow), "重复点同一档不重绘");
        assert_eq!(home.mode(), HomeMode::Workflow);
    }

    #[test]
    fn pickup_fold_toggles_and_interpolates_height() {
        let start = Instant::now();
        let mut home = HomeState::new();
        home.sync_pickup_rows(3, 120.0);
        let (height, opacity, mounted) = home.pickup_fold(start);
        assert_eq!(height, 120.0);
        assert_eq!(opacity, 1.0);
        assert!(mounted, "默认展开");

        // 折叠：中途高度回落、内容仍在挂载。
        home.toggle_pickup(start, false);
        assert!(home.pickup_collapsed());
        assert!(home.pickup_fold_running(start));
        let (mid, _, mounted) = home.pickup_fold(start + Duration::from_millis(120));
        assert!(mid > 0.0 && mid < 120.0, "折叠中途高度越界：{mid}");
        assert!(mounted, "渐出未结束前不得卸载");

        let done = start + PICKUP_FOLD_DURATION;
        let (height, opacity, mounted) = home.pickup_fold(done);
        assert!(height < 0.01, "折叠到位后高度归零：{height}");
        assert!(opacity < 0.01, "折叠到位后内容透明度归零：{opacity}");
        assert!(!mounted, "折叠到位后应卸载");
        assert!(!home.pickup_fold_running(done));

        // 再展开：从 0 回到展开高度。
        home.toggle_pickup(done, false);
        assert!(!home.pickup_collapsed());
        let (mid, _, mounted) = home.pickup_fold(done + Duration::from_millis(120));
        assert!(mid > 0.0 && mid < 120.0);
        assert!(mounted);
        let (end, opacity, _) = home.pickup_fold(done + PICKUP_FOLD_DURATION);
        assert!((end - 120.0).abs() < 0.01);
        assert!((opacity - 1.0).abs() < 0.01);
    }

    #[test]
    fn pickup_fold_snaps_when_reduce_motion_is_on() {
        let now = Instant::now();
        let mut home = HomeState::new();
        home.sync_pickup_rows(2, 80.0);
        home.toggle_pickup(now, true);
        let (height, _, mounted) = home.pickup_fold(now);
        assert!(height < 0.01);
        assert!(!mounted);
        assert!(!home.pickup_fold_running(now), "减弱动态效果时不请求重绘");
    }

    #[test]
    fn pickup_rows_change_rebuilds_fold_while_keeping_collapsed_flag() {
        let now = Instant::now();
        let mut home = HomeState::new();
        home.sync_pickup_rows(2, 80.0);
        home.toggle_pickup(now, true);
        assert!(home.pickup_collapsed());
        home.sync_pickup_rows(4, 160.0);
        assert!(home.pickup_collapsed(), "行数变化不得自动展开");
        let (height, _, mounted) = home.pickup_fold(now);
        assert!(height < 0.01);
        assert!(!mounted);
        home.sync_pickup_rows(4, 160.0);
        home.toggle_pickup(now, true);
        assert!((home.pickup_fold(now).0 - 160.0).abs() < 0.01);
    }

    #[test]
    fn focus_pulse_and_option_morph_only_advance_on_events() {
        let mut home = HomeState::new();
        assert_eq!(home.focus_pulse_seq(), 0);
        home.pulse_focus();
        home.pulse_focus();
        assert_eq!(home.focus_pulse_seq(), 2);
        for chip in [OptionChip::Model, OptionChip::Mode, OptionChip::Effort] {
            assert_eq!(home.option_morph_seq(chip), 0);
        }
        home.bump_option_morph(OptionChip::Mode);
        assert_eq!(home.option_morph_seq(OptionChip::Mode), 1);
        assert_eq!(
            home.option_morph_seq(OptionChip::Model),
            0,
            "改模式不该重播模型胶囊"
        );
        assert_eq!(home.option_morph_seq(OptionChip::Effort), 0);
        home.bump_option_morph(OptionChip::Model);
        home.bump_option_morph(OptionChip::Model);
        assert_eq!(home.option_morph_seq(OptionChip::Model), 2);
        assert!(!home.drop_hover());
        assert!(home.set_drop_hover(true));
        assert!(!home.set_drop_hover(true), "重复设置同一状态不重绘");
        assert!(home.drop_hover());
        assert!(home.set_drop_hover(false));
    }

    #[test]
    fn workflow_selection_reports_only_real_changes() {
        let mut home = HomeState::new();
        assert_eq!(home.workflow_selected(), None);
        assert!(home.select_workflow("builtin-bugfix"));
        assert!(
            !home.select_workflow("builtin-bugfix"),
            "重复选同一条不重绘"
        );
        assert_eq!(home.workflow_selected(), Some("builtin-bugfix"));
        assert!(home.select_workflow("custom"));
        assert_eq!(home.workflow_selected(), Some("custom"));
    }

    #[test]
    fn greeting_period_matches_kettu_hours() {
        assert_eq!(greeting_period(5), GreetingPeriod::Morning);
        assert_eq!(greeting_period(11), GreetingPeriod::Morning);
        assert_eq!(greeting_period(12), GreetingPeriod::Afternoon);
        assert_eq!(greeting_period(17), GreetingPeriod::Afternoon);
        assert_eq!(greeting_period(18), GreetingPeriod::Evening);
        assert_eq!(greeting_period(22), GreetingPeriod::Evening);
        assert_eq!(greeting_period(23), GreetingPeriod::Late);
        assert_eq!(greeting_period(0), GreetingPeriod::Late);
        assert_eq!(greeting_period(4), GreetingPeriod::Late);
    }

    #[test]
    fn greeting_moment_prefers_first_back_and_special_days() {
        let now = 10 * 24 * 60 * 60 * 1000;
        assert_eq!(
            greeting_moment(now, None, 9, 1),
            GreetingMoment::First,
            "从未开过会话时用首次问候"
        );
        assert_eq!(
            greeting_moment(now, Some(now - 8 * 24 * 60 * 60 * 1000), 9, 1),
            GreetingMoment::Back,
            "超过一周没来用好久不见"
        );
        assert_eq!(
            greeting_moment(now, Some(now), 23, 1),
            GreetingMoment::Late,
            "深夜优先于周一"
        );
        assert_eq!(
            greeting_moment(now, Some(now), 9, 1),
            GreetingMoment::Monday
        );
        assert_eq!(
            greeting_moment(now, Some(now), 14, 5),
            GreetingMoment::Friday
        );
        assert_eq!(
            greeting_moment(now, Some(now), 14, 6),
            GreetingMoment::Weekend
        );
        assert_eq!(
            greeting_moment(now, Some(now), 14, 0),
            GreetingMoment::Weekend
        );
        assert_eq!(
            greeting_moment(now, Some(now), 14, 3),
            GreetingMoment::Afternoon
        );
    }

    #[test]
    fn greeting_lines_keep_the_melody_name() {
        assert_eq!(
            greeting_lines(GreetingMoment::First, GreetingPeriod::Morning),
            vec!["你好，我是 Melody".to_string()]
        );
        assert_eq!(
            greeting_lines(GreetingMoment::Back, GreetingPeriod::Morning),
            vec!["好久不见，Melody".to_string()]
        );
        let afternoon = greeting_lines(GreetingMoment::Afternoon, GreetingPeriod::Afternoon);
        assert_eq!(
            afternoon.first().map(String::as_str),
            Some("下午好，Melody")
        );
        assert_eq!(afternoon.len(), 3);
        assert_eq!(
            greeting_lines(GreetingMoment::Monday, GreetingPeriod::Morning),
            vec![
                "新的一周，先做什么？".to_string(),
                "周一，慢慢进入状态".to_string()
            ]
        );
        assert_eq!(
            greeting_lines(GreetingMoment::Weekend, GreetingPeriod::Afternoon),
            vec!["周末也在忙？".to_string(), "周末，做点轻松的".to_string()]
        );
    }

    #[test]
    fn pick_line_never_repeats_the_last_line() {
        assert_eq!(pick_line_index(None, 2, 0.0), 0);
        assert_eq!(pick_line_index(None, 2, 0.99), 1);
        assert_eq!(pick_line_index(Some(0), 2, 0.0), 1);
        assert_eq!(pick_line_index(Some(0), 2, 0.99), 1);
        assert_eq!(pick_line_index(Some(1), 2, 0.0), 0);
        assert_eq!(pick_line_index(Some(1), 2, 0.99), 0);
        assert_eq!(pick_line_index(Some(1), 3, 0.0), 0);
        assert_eq!(pick_line_index(Some(1), 3, 0.5), 2);
        assert_eq!(pick_line_index(Some(1), 3, 0.99), 2);
        assert_eq!(pick_line_index(Some(0), 1, 0.5), 0);
    }

    #[test]
    fn greeting_line_is_stable_within_a_moment_and_rotates_across_them() {
        let mut home = HomeState::new();
        home.greeting_seed = 1;
        let first = home.greeting_line(1_000, None, 9, 2).to_string();
        assert_eq!(first, "你好，我是 Melody");
        assert_eq!(
            home.greeting_line(1_500, None, 9, 2),
            first,
            "同一时刻普通重绘不换句"
        );

        let monday = home.greeting_line(2_000, Some(2_000), 9, 1).to_string();
        assert!(
            monday == "新的一周，先做什么？" || monday == "周一，慢慢进入状态",
            "周一早上应显示周一句：{monday}"
        );
        assert_eq!(
            home.greeting_line(2_500, Some(2_500), 9, 1),
            monday,
            "同一 key 内保持同一句"
        );

        let friday = home.greeting_line(3_000, Some(3_000), 14, 5).to_string();
        assert!(
            friday == "周五了，收个尾" || friday == "这周辛苦了",
            "周五下午应显示周五句：{friday}"
        );

        let monday_again = home.greeting_line(4_000, Some(4_000), 9, 1).to_string();
        assert_ne!(monday_again, monday, "同一个 key 再次出现时不得重复上一句");
    }

    #[test]
    fn leaving_transition_is_finite_and_reduce_motion_gated() {
        let start = Instant::now();
        let mut home = HomeState::new();
        home.begin_leaving("s1", start, false);
        assert!(home.has_leaving());
        assert!(home.leaving_active_for("s1", start));
        assert!(home.leaving_active_for("s1", start + DURATION_BASE - Duration::from_millis(1)));
        assert!(!home.leaving_active_for("s1", start + DURATION_BASE));
        assert!(
            !home.leaving_active_for("s2", start),
            "别的会话不继承离开过渡"
        );
        home.finish_leaving();
        assert!(!home.has_leaving());

        home.begin_leaving("s1", start, true);
        assert!(!home.has_leaving(), "减弱动态效果时直接切走");

        home.begin_leaving("s1", start, false);
        home.enter("s2");
        assert!(!home.has_leaving(), "换会话应清掉旧过渡");
    }

    #[test]
    fn utc_offset_parses_date_output() {
        assert_eq!(parse_utc_offset("+0800"), Some(8 * 3600));
        assert_eq!(parse_utc_offset("-0530"), Some(-(5 * 3600 + 30 * 60)));
        assert_eq!(parse_utc_offset("+08:00"), Some(8 * 3600));
        assert_eq!(parse_utc_offset("UTC"), None);
        assert_eq!(parse_utc_offset("+2500"), None);
        assert_eq!(parse_utc_offset("+0860"), None);
    }
}
