//! 首次运行引导（首次启动 onboarding）覆盖层。
//!
//! 对标 Kettu `features/onboarding`：全新安装第一次启动时先走一个三段式引导
//! （欢迎 → 检查本机智能体 → 完成），完成后不再自动弹出。旧版 `config.json`
//! 没有 `onboarding` 字段时按「已完成」处理（见 `melody_core::config::OnboardingSettings`），
//! 不会把老用户困在引导里。
//!
//! 模块分三层，纯逻辑与 GPUI 视图分离以便单测：
//!
//! 1. **流程状态机**（[`OnboardingFlow`] / [`OnboardingStage`]）：只做有限的
//!    前进 / 返回 / 跳过 / 完成，每次真正换阶段都推进代次供入场动画重启；
//! 2. **Agent 就绪检测**（[`detect_curated_agents`]）：用 `agents-acp` 内置注册表
//!    挑一组常用预设，按各自分发方式在 PATH 上做真实探测，如实区分「可用」
//!    与「未找到」——`npx` / `uvx` 预设只说明启动器在，不代表包已下载，
//!    文案会明确写出来；
//! 3. **视图**（[`OnboardingView`]）：从 `ShellView` 根节点按配置挂载，入场与
//!    退场走 [`PresenceTransition`]，阶段切换走 [`animated_fade_slide`]，
//!    时长 / 缓动都来自 [`crate::motion`]，`reduce_motion` 时瞬时完成；失焦不卸动画（切回不重播）。
//!
//! 键盘：`Esc` 在后续阶段返回上一步、在欢迎页等同于跳过；`Enter` 前进，
//! 在完成阶段相当于点击「完成」。跳过与完成都会把 `onboarding.completed`
//! 写回配置并关闭覆盖层。

use std::{path::PathBuf, rc::Rc, time::Instant};

use agents_acp::registry::{resolve_program, AgentPreset, AgentRegistry, DistributionKind};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    box_shadow,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _, Theme,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app_state::AppState;
use crate::motion::{
    ease_standard, presence_offset, presence_opacity, transition_id, InterruptibleTransition,
    PresenceTransition, DURATION_OPEN,
};
use crate::theme_bridge::{
    CAPTION_FONT_SIZE, HEADING_FONT_SIZE, SMALL_FONT_SIZE, TITLE_FONT_SIZE, UI_LINE_HEIGHT,
    WEIGHT_MEDIUM, WEIGHT_SEMIBOLD,
};

/// Kettu 首次引导标题字号（`--text-title`）。
const ONBOARDING_TITLE_FONT_SIZE: f32 = TITLE_FONT_SIZE;
/// Kettu 首次引导标题行高（`--line-height-title`）。
const ONBOARDING_TITLE_LINE_HEIGHT: f32 = TITLE_FONT_SIZE * 1.2;
/// Kettu 首次引导区块标题字号（`--text-heading`）。
const ONBOARDING_HEADING_FONT_SIZE: f32 = HEADING_FONT_SIZE;
/// Kettu 首次引导区块标题行高（`--line-height-heading`）。
const ONBOARDING_HEADING_LINE_HEIGHT: f32 = HEADING_FONT_SIZE * UI_LINE_HEIGHT;
/// Kettu 首次引导正文字号（`--ui-size`）。
const ONBOARDING_BODY_FONT_SIZE: f32 = 13.0;
/// Kettu 首次引导正文行高（`--text-row--line-height`）。
const ONBOARDING_BODY_LINE_HEIGHT: f32 = 20.0;
/// Kettu 首次引导提示字号（`--text-small`）。
const ONBOARDING_HINT_FONT_SIZE: f32 = SMALL_FONT_SIZE;
/// Kettu 首次引导提示行高（`--text-hint--line-height`）。
const ONBOARDING_HINT_LINE_HEIGHT: f32 = 18.0;
/// Kettu 首次引导说明 / 徽章字号（`--text-caption`）。
const ONBOARDING_CAPTION_FONT_SIZE: f32 = CAPTION_FONT_SIZE;
/// Kettu 首次引导说明 / 徽章行高（`--text-caption--line-height`）。
const ONBOARDING_CAPTION_LINE_HEIGHT: f32 = 16.0;

/// 引导里检测的常用 Agent 预设 id（按展示顺序）。
///
/// 只挑 `agents-acp` 注册表里确实存在、且有明确 ACP 入口的常用预设；
/// 不编造本机没有的 Agent，也不把 55 个预设全列出来。
pub const CURATED_AGENT_IDS: &[&str] = &[
    "claude-code",
    "codex",
    "gemini",
    "opencode",
    "cursor",
    "kimi",
];

// ── 纯逻辑：阶段状态机 ──────────────────────────────────────────────────────

/// 首次引导的三个阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingStage {
    /// 欢迎页：介绍 + 开始。
    Welcome,
    /// 检查本机智能体：真实 PATH 探测结果 + 重新检测。
    Agents,
    /// 完成页：汇总这次检测到的结果与下一步入口。
    Finish,
}

impl OnboardingStage {
    /// 全部阶段（进度条与测试按此顺序）。
    pub const ALL: [Self; 3] = [Self::Welcome, Self::Agents, Self::Finish];

    /// 从 0 开始的阶段序号。
    pub fn index(self) -> usize {
        match self {
            Self::Welcome => 0,
            Self::Agents => 1,
            Self::Finish => 2,
        }
    }

    /// 稳定 key（用于动画 id 与测试）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Welcome => "welcome",
            Self::Agents => "agents",
            Self::Finish => "finish",
        }
    }
}

/// 结束引导的方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingExit {
    /// 用户走完流程点击「完成」或按 `Enter`。
    Completed,
    /// 用户点击「跳过」或按 `Esc` 离开欢迎页。
    Skipped,
}

/// `Enter` 在当前阶段触发的行为。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterAction {
    /// 前进到下一阶段。
    Advanced,
    /// 已在完成阶段，直接结束引导。
    Finish,
}

/// `Esc` 在当前阶段触发的行为。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeAction {
    /// 返回上一阶段。
    Backed,
    /// 已在欢迎页，等同于跳过引导。
    Skip,
}

/// 首次引导的有限阶段状态机（纯数据，不依赖 GPUI）。
///
/// 阶段只能按 `Welcome → Agents → Finish` 单向推进、逐级返回；每次真正
/// 换阶段都会推进 [`Self::generation`]，让视图的入场动画 id 换代重启，
/// 而阶段内的重新检测 / 重绘不会重播动画。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingFlow {
    stage: OnboardingStage,
    generation: u64,
}

impl Default for OnboardingFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl OnboardingFlow {
    /// 从欢迎页开始的新流程。
    pub fn new() -> Self {
        Self {
            stage: OnboardingStage::Welcome,
            generation: 0,
        }
    }

    /// 当前阶段。
    pub fn stage(&self) -> OnboardingStage {
        self.stage
    }

    /// 阶段切换代次（动画 id 的一部分）。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 是否还能返回上一阶段（欢迎页不能）。
    pub fn can_go_back(&self) -> bool {
        self.stage != OnboardingStage::Welcome
    }

    /// 是否已到完成阶段。
    pub fn is_finish(&self) -> bool {
        self.stage == OnboardingStage::Finish
    }

    /// 前进一个阶段；已在完成阶段时返回 `false`（停在原地，不循环）。
    pub fn next(&mut self) -> bool {
        let next = match self.stage {
            OnboardingStage::Welcome => OnboardingStage::Agents,
            OnboardingStage::Agents => OnboardingStage::Finish,
            OnboardingStage::Finish => return false,
        };
        self.transition_to(next);
        true
    }

    /// 返回上一个阶段；已在欢迎页时返回 `false`。
    pub fn back(&mut self) -> bool {
        let previous = match self.stage {
            OnboardingStage::Welcome => return false,
            OnboardingStage::Agents => OnboardingStage::Welcome,
            OnboardingStage::Finish => OnboardingStage::Agents,
        };
        self.transition_to(previous);
        true
    }

    /// `Enter` 键：中间阶段前进，完成阶段直接结束引导。
    pub fn enter(&mut self) -> EnterAction {
        if self.stage == OnboardingStage::Finish {
            EnterAction::Finish
        } else {
            self.next();
            EnterAction::Advanced
        }
    }

    /// `Esc` 键：能返回时返回上一阶段，欢迎页上等同于跳过。
    pub fn escape(&mut self) -> EscapeAction {
        if self.back() {
            EscapeAction::Backed
        } else {
            EscapeAction::Skip
        }
    }

    /// 跳过引导：返回退出原因。阶段保持不变，退场渐出期间不会闪回欢迎页；
    /// 下次重新展示时由视图新建一条流程。
    pub fn skip(&mut self) -> OnboardingExit {
        OnboardingExit::Skipped
    }

    /// 完成引导：返回退出原因。阶段保持不变，退场渐出期间继续显示完成内容。
    pub fn finish(&mut self) -> OnboardingExit {
        OnboardingExit::Completed
    }

    fn transition_to(&mut self, stage: OnboardingStage) {
        self.stage = stage;
        self.generation = self.generation.wrapping_add(1);
    }
}

// ── 纯逻辑：常用 Agent 的本机就绪检测 ───────────────────────────────────────

/// 某个 Agent 在本机的就绪状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentReadinessStatus {
    /// 启动程序（或 npx / uvx 启动器）能在 PATH 上解析到。
    Installed {
        /// 解析到的程序名或路径。
        program: String,
    },
    /// 启动程序（或启动器）不在 PATH 上。
    Missing {
        /// 缺失的程序名或启动器名。
        program: String,
    },
}

/// 一条 Agent 检测结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentReadiness {
    /// 预设 id。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 就绪状态。
    pub status: AgentReadinessStatus,
    /// 给用户看的诚实说明（路径 / 启动器 / 缺失命令）。
    pub detail: String,
}

impl AgentReadiness {
    /// 是否解析到了可执行程序（或启动器）。
    pub fn is_installed(&self) -> bool {
        matches!(self.status, AgentReadinessStatus::Installed { .. })
    }
}

/// 一次检测的汇总结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentDetection {
    /// 按展示顺序排列的检测条目。
    pub entries: Vec<AgentReadiness>,
}

impl AgentDetection {
    /// 解析到启动程序 / 启动器的条目数。
    pub fn installed_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.is_installed())
            .count()
    }

    /// 未找到的条目数。
    pub fn missing_count(&self) -> usize {
        self.entries.len() - self.installed_count()
    }

    /// 是否有可检测条目。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 已就绪的 Agent 展示名。
    pub fn installed_names(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|entry| entry.is_installed())
            .map(|entry| entry.name.as_str())
            .collect()
    }

    /// 如实汇总这次检测（不含任何伪造进度）。
    pub fn summary(&self) -> String {
        let installed = self.installed_count();
        let missing = self.missing_count();
        let total = installed + missing;
        if self.is_empty() {
            return "没有可检测的智能体".to_string();
        }
        if installed == 0 {
            format!("未在本机找到可用的智能体（共检测 {total} 个）")
        } else {
            format!("已找到 {installed} 个可用的智能体（共检测 {total} 个）")
        }
    }
}

/// 按注册表和探测函数评估一组预设 id；不存在的 id 直接忽略。
///
/// 探测函数返回 `Some(路径)` 表示该程序在 PATH 上可解析，`None` 表示未找到。
/// 生产路径传 [`resolve_program`]（它会应用 `agents_acp` 的 GUI 补全 PATH），
/// 单测可注入纯函数，避免依赖机器上实际装了什么。
pub fn evaluate_agent_readiness(
    registry: &AgentRegistry,
    ids: &[&str],
    mut probe: impl FnMut(&str) -> Option<PathBuf>,
) -> AgentDetection {
    let mut entries = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(preset) = registry.resolve(id) else {
            continue;
        };
        entries.push(evaluate_preset(preset, &mut probe));
    }
    AgentDetection { entries }
}

fn evaluate_preset(
    preset: &AgentPreset,
    probe: &mut impl FnMut(&str) -> Option<PathBuf>,
) -> AgentReadiness {
    let name = preset.name.clone();
    let id = preset.id.clone();
    let has_explicit_command = !preset.command.trim().is_empty();
    match preset.distribution.kind {
        // 与 `AgentPreset::is_installed` 同一语义：没有显式 command 的
        // npx / uvx 预设只能检查启动器在不在，包本身还没下载；这里如实说明。
        DistributionKind::Npx | DistributionKind::Uvx if !has_explicit_command => {
            let launcher = if preset.distribution.kind == DistributionKind::Npx {
                "npx"
            } else {
                "uvx"
            };
            let package = preset.distribution.package.as_str();
            match probe(launcher) {
                Some(path) => AgentReadiness {
                    id,
                    name,
                    status: AgentReadinessStatus::Installed {
                        program: path.display().to_string(),
                    },
                    detail: format!("{launcher} 启动器已就绪（首次运行会下载包 {package}）"),
                },
                None => AgentReadiness {
                    id,
                    name,
                    status: AgentReadinessStatus::Missing {
                        program: launcher.to_string(),
                    },
                    detail: format!("未在 PATH 找到启动器 {launcher}"),
                },
            }
        }
        _ => {
            let program = preset.program_name().to_string();
            match probe(&program) {
                Some(path) => AgentReadiness {
                    id,
                    name,
                    status: AgentReadinessStatus::Installed {
                        program: path.display().to_string(),
                    },
                    detail: path.display().to_string(),
                },
                None => AgentReadiness {
                    id,
                    name,
                    status: AgentReadinessStatus::Missing {
                        program: program.clone(),
                    },
                    detail: format!("未在 PATH 找到命令 {program}"),
                },
            }
        }
    }
}

/// 用内置注册表 + 真实 `PATH` 探测 [`CURATED_AGENT_IDS`]。
pub fn detect_curated_agents() -> AgentDetection {
    let registry = AgentRegistry::builtin();
    evaluate_agent_readiness(&registry, CURATED_AGENT_IDS, resolve_program)
}

// ── 视图：GPUI 覆盖层 ────────────────────────────────────────────────────────

/// 关闭引导后把焦点还给壳层的回调。
pub type OnboardingDismissed = Rc<dyn Fn(&mut Window, &mut App)>;

/// 首次运行引导覆盖层。
///
/// 显隐目标是配置里的 `onboarding.should_show()`：全新安装配置为 `false`
/// （展示），完成 / 跳过时经 `AppState::replace_config` 写回 `true`（隐藏）。
/// 自身状态机与检测结果只服务展示，不另存一份「是否已完成」。
pub struct OnboardingView {
    app_state: Entity<AppState>,
    flow: OnboardingFlow,
    detection: AgentDetection,
    presence: PresenceTransition,
    /// 步进指示条连续滑行位置（`0..=2`，320ms）。
    step_anim: InterruptibleTransition,
    /// 阶段切换方向：`+1.0` 前进、`-1.0` 后退。
    step_dir: f32,
    /// 上一帧的阶段下标（用于推导切换方向）。
    last_stage_index: usize,
    visible: bool,
    on_dismissed: OnboardingDismissed,
}

impl OnboardingView {
    /// 构造引导视图；是否展示由当前配置决定。
    pub fn new(
        app_state: Entity<AppState>,
        on_dismissed: OnboardingDismissed,
        cx: &mut Context<Self>,
    ) -> Self {
        let visible = app_state
            .read(cx)
            .config_snapshot()
            .onboarding
            .should_show();
        let detection = if visible {
            detect_curated_agents()
        } else {
            AgentDetection::default()
        };
        Self {
            app_state,
            flow: OnboardingFlow::new(),
            detection,
            // 从 0 起跑：装配后的第一帧 `set_open(true)` 才会播入场淡入。
            presence: PresenceTransition::new(false, DURATION_OPEN),
            step_anim: InterruptibleTransition::new(0.0, DURATION_OPEN),
            step_dir: 1.0,
            last_stage_index: 0,
            visible,
            on_dismissed,
        }
    }

    /// 当前是否应该展示（配置要求展示且尚未结束）。
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 是否仍需挂载：展示中，或退场渐出尚未播完。
    pub fn is_mounted(&self, now: Instant) -> bool {
        self.presence.is_mounted(now)
    }

    /// 当前阶段（测试与壳层自检用）。
    #[cfg(test)]
    pub fn stage(&self) -> OnboardingStage {
        self.flow.stage()
    }

    /// 处理引导打开期间的键盘：`Esc` 返回 / 跳过，`Enter` 前进 / 完成。
    ///
    /// 带修饰键的快捷键不在这里处理（留给应用级菜单，例如退出）。
    pub fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.visible {
            return;
        }
        if event.keystroke.modifiers.number_of_modifiers() != 0 {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => match self.flow.escape() {
                EscapeAction::Backed => {
                    cx.notify();
                }
                EscapeAction::Skip => self.skip(window, cx),
            },
            "enter" => match self.flow.enter() {
                EnterAction::Advanced => {
                    if self.flow.stage() == OnboardingStage::Agents {
                        self.detection = detect_curated_agents();
                    }
                    cx.notify();
                }
                EnterAction::Finish => self.complete(window, cx),
            },
            _ => {}
        }
    }

    /// 前进到下一阶段；进入智能体阶段时重新做一次真实检测。
    fn advance(&mut self, cx: &mut Context<Self>) {
        if self.flow.next() && self.flow.stage() == OnboardingStage::Agents {
            self.detection = detect_curated_agents();
        }
        cx.notify();
    }

    /// 返回上一阶段。
    fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.flow.back() {
            cx.notify();
        }
    }

    /// 重新检测本机智能体（同步 PATH 探测，不伪造「检测中」占位）。
    fn refresh_agents(&mut self, cx: &mut Context<Self>) {
        self.detection = detect_curated_agents();
        cx.notify();
    }

    /// 「完成」：写回已完成标记、播退场并归还焦点。
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_with(OnboardingExit::Completed, window, cx);
    }

    /// 「跳过」：写回跳过（同样视为已完成）并关闭。
    fn skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_with(OnboardingExit::Skipped, window, cx);
    }

    fn close_with(&mut self, exit: OnboardingExit, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        match exit {
            OnboardingExit::Completed => {
                self.flow.finish();
            }
            OnboardingExit::Skipped => {
                self.flow.skip();
            }
        }
        self.visible = false;
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion_enabled = !reduce_motion;
        self.presence
            .set_open(false, Instant::now(), !motion_enabled);
        self.app_state.update(cx, |state, cx| {
            let mut config = state.config_snapshot();
            match exit {
                OnboardingExit::Completed => config.onboarding.mark_completed(),
                OnboardingExit::Skipped => config.onboarding.mark_skipped(),
            }
            state.replace_config(config, cx);
        });
        cx.notify();
        let on_dismissed = self.on_dismissed.clone();
        on_dismissed(window, cx);
    }

    fn render_steps(&self, theme: &Theme, stage: OnboardingStage, step_pos: f32) -> AnyElement {
        let at = stage.index() + 1;
        let count = OnboardingStage::ALL.len();
        let mut bars = h_flex().items_center().gap(px(6.));
        for index in 0..count {
            let weight = (1.0 - (step_pos - index as f32).abs()).clamp(0.0, 1.0);
            let width = 18.0 + 11.0 * weight;
            let color = if index + 1 == at {
                theme.primary
            } else if index + 1 < at {
                theme.foreground.alpha(0.34)
            } else {
                theme.border
            };
            bars = bars.child(div().w(px(width)).h(px(4.)).rounded(px(2.)).bg(color));
        }
        bars.child(
            div()
                .ml(px(8.))
                .text_size(px(ONBOARDING_HINT_FONT_SIZE))
                .line_height(px(ONBOARDING_HINT_LINE_HEIGHT))
                .text_color(theme.muted_foreground)
                .child(format!("第 {at} 步，共 {count} 步")),
        )
        .into_any_element()
    }

    fn render_agent_row(&self, entry: &AgentReadiness, theme: &Theme) -> AnyElement {
        let installed = entry.is_installed();
        let initial = entry
            .name
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        let status = if installed {
            h_flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(999.))
                .bg(theme.success.alpha(0.14))
                .text_color(theme.success)
                .child(Icon::new(IconName::Check).size_3())
                .child(
                    div()
                        .text_size(px(ONBOARDING_CAPTION_FONT_SIZE))
                        .line_height(px(ONBOARDING_CAPTION_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_MEDIUM))
                        .child("可用"),
                )
                .into_any_element()
        } else {
            div()
                .flex_none()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(999.))
                .bg(theme.muted)
                .text_size(px(ONBOARDING_CAPTION_FONT_SIZE))
                .line_height(px(ONBOARDING_CAPTION_LINE_HEIGHT))
                .font_weight(FontWeight(WEIGHT_MEDIUM))
                .text_color(theme.muted_foreground)
                .child("未找到")
                .into_any_element()
        };
        h_flex()
            .id(SharedString::from(format!("onboarding-agent-{}", entry.id)))
            .w_full()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .hover({
                let hover_border = theme.border.alpha(0.95);
                move |style| {
                    style.border_color(hover_border).shadow(vec![box_shadow(
                        0.,
                        2.,
                        6.,
                        0.,
                        black().opacity(0.06),
                    )])
                }
            })
            .child(
                // 对齐 Kettu `onboarding.css` `.kob-agent__tile`：白底 + 细描边中性方块。
                div()
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .bg(if installed {
                        theme.background
                    } else {
                        theme.muted.alpha(0.6)
                    })
                    .border_1()
                    .border_color(if installed {
                        theme.border
                    } else {
                        theme.border.alpha(0.6)
                    })
                    .text_size(px(ONBOARDING_BODY_FONT_SIZE))
                    .line_height(px(ONBOARDING_BODY_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .text_color(if installed {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .child(initial),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(ONBOARDING_BODY_FONT_SIZE))
                                    .line_height(px(ONBOARDING_BODY_LINE_HEIGHT))
                                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                                    .text_color(theme.foreground)
                                    .child(entry.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(ONBOARDING_CAPTION_FONT_SIZE))
                                    .line_height(px(ONBOARDING_CAPTION_LINE_HEIGHT))
                                    .text_color(theme.muted_foreground)
                                    .child(entry.id.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(ONBOARDING_HINT_FONT_SIZE))
                            .line_height(px(ONBOARDING_HINT_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .overflow_hidden()
                            .child(entry.detail.clone()),
                    ),
            )
            .child(status)
            .into_any_element()
    }

    fn render_stage_body(&self, stage: OnboardingStage, theme: &Theme) -> AnyElement {
        match stage {
            OnboardingStage::Welcome => v_flex()
                .id("onboarding-welcome")
                .w_full()
                .gap(px(10.))
                .child(
                    // 对齐 Kettu `onboarding.css` `.kob-gt[data-size='lg']`：柔和中性底 + 细描边。
                    div()
                        .size(px(48.))
                        .mb(px(14.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(14.))
                        .bg(theme.muted.alpha(0.65))
                        .border_1()
                        .border_color(theme.border)
                        .text_color(theme.foreground)
                        .child(Icon::new(IconName::Sparkles).size_6()),
                )
                .child(
                    div()
                        .id("onboarding-title")
                        .text_size(px(ONBOARDING_TITLE_FONT_SIZE))
                        .line_height(px(ONBOARDING_TITLE_LINE_HEIGHT))
                        .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                        .text_color(theme.foreground)
                        .child("欢迎使用 Melody Alpha"),
                )
                .child(
                    div()
                        .max_w(px(400.))
                        .text_size(px(ONBOARDING_BODY_FONT_SIZE))
                        .line_height(px(ONBOARDING_BODY_LINE_HEIGHT))
                        .text_color(theme.muted_foreground)
                        .child(
                            "把你在用的编码智能体放进同一个窗口：Claude Code、Codex、OpenCode 等都可以在这里直接驱动，沿用终端里已有的安装与登录。",
                        ),
                )
                .child(
                    h_flex()
                        .mt(px(14.))
                        .items_center()
                        .gap(px(7.))
                        .text_size(px(ONBOARDING_HINT_FONT_SIZE))
                        .line_height(px(ONBOARDING_HINT_LINE_HEIGHT))
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(IconName::ShieldCheck).size_3())
                        .child("你的会话、工作区与文件都留在这台电脑上"),
                )
                .into_any_element(),
            OnboardingStage::Agents => {
                let mut list = probe(
                    v_flex()
                        .id("onboarding-agents-list")
                        .w_full()
                        .gap(px(6.))
                        .max_h(px(292.))
                        .overflow_y_scroll(),
                    "onboarding-agents-list",
                );
                for entry in &self.detection.entries {
                    list = list.child(self.render_agent_row(entry, theme));
                }
                v_flex()
                    .id("onboarding-agents")
                    .w_full()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("onboarding-title")
                            .text_size(px(ONBOARDING_TITLE_FONT_SIZE))
                            .line_height(px(ONBOARDING_TITLE_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child("检查本机的智能体"),
                    )
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_size(px(ONBOARDING_BODY_FONT_SIZE))
                            .line_height(px(ONBOARDING_BODY_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(
                                "下面是在本机 PATH 上对常用启动命令的真实检测；npx / uvx 分发只说明启动器在，首次运行仍会下载对应包。",
                            ),
                    )
                    .child(
                        div()
                            .id("onboarding-agents-summary")
                            .mt(px(6.))
                            .text_size(px(ONBOARDING_HINT_FONT_SIZE))
                            .line_height(px(ONBOARDING_HINT_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(self.detection.summary()),
                    )
                    .child(list)
                    .into_any_element()
            }
            OnboardingStage::Finish => {
                let installed = self.detection.installed_count();
                let lead = if installed > 0 {
                    format!(
                        "已在本机找到 {} 个可用的智能体，可以开始工作了。",
                        installed
                    )
                } else {
                    "这次没有在本机 PATH 上找到可用的智能体。你仍然可以继续，之后在「设置 › Agent」里安装或添加。"
                        .to_string()
                };
                let names = self.detection.installed_names();
                v_flex()
                    .id("onboarding-finish")
                    .w_full()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(48.))
                            .mb(px(14.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(14.))
                            .bg(theme.success.alpha(0.14))
                            .text_color(theme.success)
                            .child(Icon::new(IconName::CircleCheck).size_6()),
                    )
                    .child(
                        div()
                            .id("onboarding-title")
                            .text_size(px(ONBOARDING_TITLE_FONT_SIZE))
                            .line_height(px(ONBOARDING_TITLE_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child("一切就绪"),
                    )
                    .child(
                        div()
                            .max_w(px(400.))
                            .text_size(px(ONBOARDING_BODY_FONT_SIZE))
                            .line_height(px(ONBOARDING_BODY_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(lead),
                    )
                    .when(!names.is_empty(), |this| {
                        this.child(
                            div()
                                .mt(px(6.))
                                .text_size(px(ONBOARDING_HINT_FONT_SIZE))
                                .line_height(px(ONBOARDING_HINT_LINE_HEIGHT))
                                .text_color(theme.primary)
                                .child(format!("可用：{}", names.join("、"))),
                        )
                    })
                    .child(
                        v_flex()
                            .mt(px(14.))
                            .gap(px(8.))
                            .px(px(14.))
                            .py(px(12.))
                            .rounded(px(12.))
                            .bg(theme.muted)
                            .child(self.render_tip(
                                IconName::Terminal,
                                "随时调整",
                                "在「设置 › Agent」里添加、禁用或自定义启动命令。",
                                theme,
                            ))
                            .child(self.render_tip(
                                IconName::Info,
                                "本机优先",
                                "配置与工作台数据都存在这台电脑上，首次引导不会再出现。",
                                theme,
                            )),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_tip(
        &self,
        icon: IconName,
        title: &'static str,
        detail: &'static str,
        theme: &Theme,
    ) -> AnyElement {
        h_flex()
            .w_full()
            .items_start()
            .gap(px(10.))
            .child(
                div()
                    .size(px(26.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .child(Icon::new(icon).size_4()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(ONBOARDING_BODY_FONT_SIZE))
                            .line_height(px(ONBOARDING_BODY_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(ONBOARDING_HINT_FONT_SIZE))
                            .line_height(px(ONBOARDING_HINT_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    ),
            )
            .into_any_element()
    }

    fn render_footer(
        &self,
        stage: OnboardingStage,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = cx.entity().downgrade();
        let hint = if self.flow.is_finish() {
            "Esc 返回 · Enter 完成"
        } else if self.flow.can_go_back() {
            "Esc 返回 · Enter 继续"
        } else {
            "Esc 跳过 · Enter 开始"
        };
        let back_button = {
            let view = view.clone();
            Button::new("onboarding-back")
                .ghost()
                .large()
                .label("返回")
                .icon(Icon::new(IconName::ArrowLeft).size_4())
                .on_click(move |_, _window, cx| {
                    let _ = view.update(cx, |this, cx| this.go_back(cx));
                })
        };
        let skip_button = {
            let view = view.clone();
            move || {
                let view = view.clone();
                Button::new("onboarding-skip")
                    .ghost()
                    .large()
                    .label("跳过")
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.skip(window, cx));
                    })
            }
        };

        let mut footer = h_flex()
            .id("onboarding-footer")
            .w_full()
            .items_center()
            .gap(px(8.))
            .pt(px(20.));
        match stage {
            OnboardingStage::Welcome => {
                footer = footer.child(skip_button());
            }
            _ => {
                footer = footer.child(back_button);
            }
        }
        footer = footer.child(
            div()
                .flex_1()
                .text_size(px(ONBOARDING_HINT_FONT_SIZE))
                .line_height(px(ONBOARDING_HINT_LINE_HEIGHT))
                .text_color(theme.muted_foreground)
                .child(hint),
        );
        match stage {
            OnboardingStage::Welcome => {
                let view = view.clone();
                footer = footer.child(probe(
                    Button::new("onboarding-start")
                        .primary()
                        .large()
                        .label("开始")
                        .icon(Icon::new(IconName::ArrowRight).size_4())
                        .on_click(move |_, _window, cx| {
                            let _ = view.update(cx, |this, cx| this.advance(cx));
                        }),
                    "onboarding-start",
                ));
            }
            OnboardingStage::Agents => {
                let refresh_view = view.clone();
                let advance_view = view.clone();
                footer = footer
                    .child(probe(
                        Button::new("onboarding-refresh")
                            .outline()
                            .large()
                            .label("重新检测")
                            .icon(Icon::new(IconName::RefreshCw).size_4())
                            .on_click(move |_, _window, cx| {
                                let _ = refresh_view.update(cx, |this, cx| this.refresh_agents(cx));
                            }),
                        "onboarding-refresh",
                    ))
                    .child(skip_button())
                    .child(probe(
                        Button::new("onboarding-next")
                            .primary()
                            .large()
                            .label("下一步")
                            .icon(Icon::new(IconName::ArrowRight).size_4())
                            .on_click(move |_, _window, cx| {
                                let _ = advance_view.update(cx, |this, cx| this.advance(cx));
                            }),
                        "onboarding-next",
                    ));
            }
            OnboardingStage::Finish => {
                let view = view.clone();
                footer = footer.child(probe(
                    Button::new("onboarding-finish")
                        .primary()
                        .large()
                        .label("完成")
                        .icon(Icon::new(IconName::Check).size_4())
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| this.complete(window, cx));
                        }),
                    "onboarding-finish",
                ));
            }
        }
        footer.into_any_element()
    }

    fn render_side_stage(&self, stage: OnboardingStage, theme: &Theme) -> AnyElement {
        let (label, headline, lead) = match stage {
            OnboardingStage::Welcome => (
                "MELODY ALPHA",
                "你的智能体，一个窗口",
                "先确认本机有哪些可用的编码智能体，再进入工作台。",
            ),
            OnboardingStage::Agents => (
                "本机检测",
                "只看真实的启动命令",
                "检查的是 PATH 上的可执行程序与 npx / uvx 启动器，不猜测、不伪造状态。",
            ),
            OnboardingStage::Finish => (
                "准备就绪",
                "接下来由你决定",
                "随时可以在设置里调整 Agent、外观与工作流。",
            ),
        };
        v_flex()
            .id("onboarding-side-stage")
            .w(px(320.))
            .h_full()
            .flex_none()
            .gap(px(16.))
            .px(px(28.))
            .py(px(32.))
            .bg(theme.muted)
            .border_l_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(ONBOARDING_CAPTION_FONT_SIZE))
                            .line_height(px(ONBOARDING_CAPTION_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.primary)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(ONBOARDING_HEADING_FONT_SIZE))
                            .line_height(px(ONBOARDING_HEADING_LINE_HEIGHT))
                            .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                            .text_color(theme.foreground)
                            .child(headline),
                    )
                    .child(
                        div()
                            .text_size(px(ONBOARDING_BODY_FONT_SIZE))
                            .line_height(px(ONBOARDING_BODY_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(lead),
                    ),
            )
            .child(
                v_flex()
                    .mt_auto()
                    .gap(px(10.))
                    .child(self.render_tip(
                        IconName::Terminal,
                        "驱动你已有的 Agent",
                        "沿用终端里的安装与登录，不要求额外注册。",
                        theme,
                    ))
                    .child(self.render_tip(
                        IconName::Sparkles,
                        "多智能体并排",
                        "Claude Code、Codex、OpenCode 等在一个窗口里协作。",
                        theme,
                    ))
                    .child(self.render_tip(
                        IconName::ShieldCheck,
                        "数据留在本机",
                        "会话、工作区与设置都保存在这台电脑上。",
                        theme,
                    )),
            )
            .into_any_element()
    }
}

impl Render for OnboardingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduce_motion = self.app_state.read(cx).reduce_motion();
        let motion_enabled = !reduce_motion;

        // 配置是显隐的唯一真源：外部导入 / 重置配置时这里也会跟着对齐。
        let should_show = self
            .app_state
            .read(cx)
            .config_snapshot()
            .onboarding
            .should_show();
        if should_show && !self.visible {
            self.flow = OnboardingFlow::new();
            self.detection = detect_curated_agents();
        }
        self.visible = should_show;
        self.presence.set_open(self.visible, now, !motion_enabled);
        if !self.presence.is_mounted(now) {
            return div().into_any_element();
        }
        if self.presence.is_running(now) {
            window.request_animation_frame();
        }
        let progress = self.presence.progress(now);
        let theme = cx.theme().clone();
        let stage = self.flow.stage();
        let stage_idx = stage.index();
        if stage_idx != self.last_stage_index {
            self.step_dir = if stage_idx >= self.last_stage_index {
                1.0
            } else {
                -1.0
            };
            self.last_stage_index = stage_idx;
        }
        self.step_anim
            .retarget(stage_idx as f32, now, !motion_enabled);
        if self.step_anim.is_running(now) {
            window.request_animation_frame();
        }
        let step_pos = self.step_anim.value_at(now);
        let step_dir = self.step_dir;

        let steps = self.render_steps(&theme, stage, step_pos);
        let body = self.render_stage_body(stage, &theme);
        let animated_body = if motion_enabled {
            div()
                .w_full()
                .overflow_hidden()
                .child(div().w_full().child(body).with_animation(
                    transition_id("onboarding-stage", stage.key(), self.flow.generation()),
                    Animation::new(DURATION_OPEN).with_easing(ease_standard),
                    move |this, delta| {
                        this.opacity(delta)
                            .relative()
                            .left(px(12.0 * step_dir * (1.0 - delta)))
                    },
                ))
                .into_any_element()
        } else {
            body
        };
        let footer = self.render_footer(stage, &theme, cx);
        let side = self.render_side_stage(stage, &theme);

        let exit_shift = if !self.visible {
            -24.0 * (1.0 - presence_opacity(progress))
        } else {
            0.0
        };
        let left = v_flex()
            .id("onboarding-content")
            .relative()
            .left(px(exit_shift))
            .flex_1()
            .min_w_0()
            .h_full()
            .justify_between()
            .px(px(44.))
            .pt(px(34.))
            .pb(px(26.))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(16.))
                    .child(steps)
                    .child(animated_body),
            )
            .child(footer);

        let panel = probe(
            h_flex()
                .id("onboarding-panel")
                .relative()
                .top(presence_offset(progress))
                .w(px(880.))
                .h(px(560.))
                .rounded(px(18.))
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .shadow(vec![box_shadow(0., 24., 64., 0., black().opacity(0.28))])
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(left)
                .child(side),
            "onboarding-panel",
        );

        div()
            .id("onboarding-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background)
            .occlude()
            .opacity(presence_opacity(progress))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(panel)
            .into_any_element()
    }
}

/// 给布局探针挂上 `debug_selector`（仅测试构建记录边界）。
#[cfg(test)]
fn probe<E: InteractiveElement>(el: E, selector: &'static str) -> E {
    el.debug_selector(move || selector.to_string())
}

#[cfg(not(test))]
fn probe<E>(el: E, _selector: &'static str) -> E {
    el
}

// 说明：逐个导入，避免 `use super::*` 把 gpui 的 `test` 属性宏带进来。
#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use std::{cell::Cell, path::PathBuf, rc::Rc};

    use agents_acp::AgentRegistry;
    use gpui_kit::{
        div, px, size, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
        IntoElement, KeyDownEvent, Modifiers, ParentElement as _, Render, Styled as _,
        TestAppContext, Window,
    };
    use melody_core::{AppConfig, ConfigStore};

    use super::{
        detect_curated_agents, evaluate_agent_readiness, AgentDetection, AgentReadinessStatus,
        EnterAction, EscapeAction, OnboardingDismissed, OnboardingExit, OnboardingFlow,
        OnboardingStage, OnboardingView, CURATED_AGENT_IDS,
    };
    use crate::app_state::AppState;

    #[test]
    fn flow_transitions_are_finite_and_generation_tracks_real_changes() {
        let mut flow = OnboardingFlow::new();
        assert_eq!(flow.stage(), OnboardingStage::Welcome);
        assert_eq!(flow.generation(), 0);
        assert!(!flow.can_go_back());

        // 欢迎页返回是空操作，代次不变。
        assert!(!flow.back());
        assert_eq!(flow.generation(), 0);

        // 前进：Welcome → Agents → Finish，每次换阶段都推进代次。
        assert!(flow.next());
        assert_eq!(flow.stage(), OnboardingStage::Agents);
        assert_eq!(flow.generation(), 1);
        assert!(flow.can_go_back());
        assert!(flow.next());
        assert_eq!(flow.stage(), OnboardingStage::Finish);
        assert_eq!(flow.generation(), 2);
        assert!(flow.is_finish());

        // 完成阶段再前进停在原地，不循环回欢迎页。
        assert!(!flow.next());
        assert_eq!(flow.stage(), OnboardingStage::Finish);
        assert_eq!(flow.generation(), 2);

        // 逐级返回并重新前进。
        assert!(flow.back());
        assert_eq!(flow.stage(), OnboardingStage::Agents);
        assert_eq!(flow.generation(), 3);
        assert!(flow.back());
        assert_eq!(flow.stage(), OnboardingStage::Welcome);
        assert_eq!(flow.generation(), 4);
        assert!(!flow.back());
        assert_eq!(flow.generation(), 4);
    }

    #[test]
    fn enter_and_escape_map_to_advance_back_skip_and_finish() {
        let mut flow = OnboardingFlow::new();
        // Esc 在欢迎页 = 跳过；流程不前进。
        assert_eq!(flow.escape(), EscapeAction::Skip);
        assert_eq!(flow.stage(), OnboardingStage::Welcome);

        // Enter：欢迎页 → 智能体 → 完成 → 结束。
        assert_eq!(flow.enter(), EnterAction::Advanced);
        assert_eq!(flow.stage(), OnboardingStage::Agents);
        assert_eq!(flow.escape(), EscapeAction::Backed);
        assert_eq!(flow.stage(), OnboardingStage::Welcome);
        assert_eq!(flow.enter(), EnterAction::Advanced);
        assert_eq!(flow.enter(), EnterAction::Advanced);
        assert_eq!(flow.stage(), OnboardingStage::Finish);
        assert_eq!(flow.enter(), EnterAction::Finish);
        assert_eq!(
            flow.stage(),
            OnboardingStage::Finish,
            "Finish 只报告结束，不自己复位"
        );

        // 显式跳过 / 完成返回对应原因，并保持当前阶段（退场渐出不闪回）。
        let mut skip_flow = OnboardingFlow::new();
        skip_flow.next();
        assert_eq!(skip_flow.skip(), OnboardingExit::Skipped);
        assert_eq!(skip_flow.stage(), OnboardingStage::Agents);

        let mut finish_flow = OnboardingFlow::new();
        finish_flow.next();
        finish_flow.next();
        assert_eq!(finish_flow.finish(), OnboardingExit::Completed);
        assert_eq!(finish_flow.stage(), OnboardingStage::Finish);
    }

    #[test]
    fn curated_agent_ids_all_resolve_in_the_builtin_registry() {
        let registry = AgentRegistry::builtin();
        for id in CURATED_AGENT_IDS {
            assert!(
                registry.resolve(id).is_some(),
                "引导检测的 Agent `{id}` 必须在内置注册表里存在"
            );
        }
        assert_eq!(
            CURATED_AGENT_IDS.len(),
            CURATED_AGENT_IDS
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            "常用 Agent 列表不能重复"
        );
    }

    #[test]
    fn agent_detection_reports_honest_installed_and_missing_status() {
        let registry = AgentRegistry::builtin();

        // 所有程序都探测不到：全部「未找到」，汇总如实写明数量。
        let none = evaluate_agent_readiness(&registry, CURATED_AGENT_IDS, |_| None);
        assert_eq!(none.entries.len(), CURATED_AGENT_IDS.len());
        assert_eq!(none.installed_count(), 0);
        assert_eq!(none.missing_count(), CURATED_AGENT_IDS.len());
        assert!(none.entries.iter().all(|entry| !entry.is_installed()));
        let summary = none.summary();
        assert!(summary.contains("未在本机找到"), "{summary}");
        assert!(summary.contains(&format!("共检测 {}", CURATED_AGENT_IDS.len())));

        // 只有原生二进制的 opencode 在 PATH 上：只有它算可用，并给出真实路径。
        let opencode_path = PathBuf::from("/opt/homebrew/bin/opencode");
        let some = evaluate_agent_readiness(&registry, CURATED_AGENT_IDS, |program| {
            (program == "opencode").then(|| opencode_path.clone())
        });
        assert_eq!(some.installed_count(), 1);
        assert_eq!(some.installed_names(), vec!["OpenCode"]);
        let opencode = some
            .entries
            .iter()
            .find(|entry| entry.id == "opencode")
            .expect("opencode 条目");
        assert_eq!(
            opencode.status,
            AgentReadinessStatus::Installed {
                program: "/opt/homebrew/bin/opencode".to_string()
            }
        );
        assert!(opencode.detail.contains("/opt/homebrew/bin/opencode"));
        let summary = some.summary();
        assert!(summary.contains("已找到 1 个可用的智能体"), "{summary}");
        assert_eq!(some.missing_count(), CURATED_AGENT_IDS.len() - 1);

        // npx 分发：只有 npx 启动器在就说明「启动器就绪」，文案明确写出包与
        // 首次运行会下载，不假装 npx 包已经装好；uvx 同理。
        let launcher_only = evaluate_agent_readiness(&registry, CURATED_AGENT_IDS, |program| {
            (program == "npx").then(|| PathBuf::from("/usr/local/bin/npx"))
        });
        let claude = launcher_only
            .entries
            .iter()
            .find(|entry| entry.id == "claude-code")
            .expect("claude-code 条目");
        assert!(claude.is_installed());
        assert!(
            claude.detail.contains("npx 启动器已就绪"),
            "{}",
            claude.detail
        );
        assert!(
            claude.detail.contains("首次运行会下载包"),
            "{}",
            claude.detail
        );
        let gemini = launcher_only
            .entries
            .iter()
            .find(|entry| entry.id == "gemini")
            .expect("gemini 条目");
        assert!(!gemini.is_installed());
        assert!(gemini.detail.contains("未在 PATH 找到命令 gemini"));
        assert_eq!(
            launcher_only.installed_count(),
            2,
            "claude-code 与 codex 都走 npx"
        );

        // 未知 id 被忽略；空列表不会编造条目。
        let unknown = evaluate_agent_readiness(&registry, &["no-such-agent"], |_| None);
        assert!(unknown.is_empty());
        assert_eq!(unknown.summary(), "没有可检测的智能体");
        assert_eq!(AgentDetection::default().installed_count(), 0);
    }

    #[test]
    fn real_path_detection_is_consistent_and_finite() {
        // 真实 PATH 探测：条数与常用列表一致，installed + missing == total，
        // 且 npx 分发与 registry 的 is_installed 语义一致（都只看启动器）。
        let detection = detect_curated_agents();
        assert_eq!(detection.entries.len(), CURATED_AGENT_IDS.len());
        assert_eq!(
            detection.installed_count() + detection.missing_count(),
            detection.entries.len()
        );
        assert_eq!(detection.is_empty(), detection.entries.is_empty());
    }

    struct FlowHarness {
        onboarding: Entity<OnboardingView>,
        focus: FocusHandle,
    }

    impl Render for FlowHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .relative()
                .track_focus(&self.focus)
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if this.onboarding.read(cx).is_visible() {
                        this.onboarding
                            .update(cx, |view, cx| view.on_key_down(event, window, cx));
                        cx.stop_propagation();
                    }
                }))
                .child(self.onboarding.clone())
        }
    }

    #[gpui_kit::test]
    fn overlay_shows_from_config_flag_and_hides_after_completing(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().expect("临时目录");
        let store = ConfigStore::new(dir.path().join("config"));
        let mut config = AppConfig::default();
        config.appearance.reduce_motion = true;
        assert!(config.onboarding.should_show(), "全新配置应展示引导");
        let app_state = cx.update(|cx| cx.new(|_| AppState::new(store.clone(), config)));
        let state_for_test = app_state.clone();

        let dismissed = Rc::new(Cell::new(0usize));
        let dismissed_handler = dismissed.clone();
        let on_dismissed: OnboardingDismissed = Rc::new(move |_window, _cx| {
            dismissed_handler.set(dismissed_handler.get() + 1);
        });

        let (harness, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let onboarding = cx.new(|cx| OnboardingView::new(app_state.clone(), on_dismissed, cx));
            FlowHarness { onboarding, focus }
        });
        cx.simulate_resize(size(px(960.), px(700.)));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            harness.read_with(cx, |h, cx| h.onboarding.read(cx).is_visible()),
            "配置为未完成时覆盖层应可见"
        );
        assert!(cx.debug_bounds("onboarding-panel").is_some());
        assert!(cx.debug_bounds("onboarding-start").is_some());

        // 点击「开始」：欢迎 → 智能体（进入时重新做真实检测）。
        let start_center = cx
            .debug_bounds("onboarding-start")
            .expect("开始按钮应有布局边界")
            .center();
        cx.simulate_click(start_center, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            harness.read_with(cx, |h, cx| h.onboarding.read(cx).stage()),
            OnboardingStage::Agents
        );
        assert!(cx.debug_bounds("onboarding-agents-list").is_some());
        assert!(cx.debug_bounds("onboarding-next").is_some());
        let refresh_center = cx
            .debug_bounds("onboarding-refresh")
            .expect("重新检测按钮应有布局边界")
            .center();
        assert!(refresh_center.x.as_f32() > 0.0);

        // 点击「重新检测」留在当前阶段，不重置流程。
        cx.simulate_click(refresh_center, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            harness.read_with(cx, |h, cx| h.onboarding.read(cx).stage()),
            OnboardingStage::Agents
        );

        // Esc 回到欢迎页，再 Enter 两次到完成阶段。
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            harness.read_with(cx, |h, cx| h.onboarding.read(cx).stage()),
            OnboardingStage::Welcome
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert_eq!(
            harness.read_with(cx, |h, cx| h.onboarding.read(cx).stage()),
            OnboardingStage::Finish
        );
        assert!(cx.debug_bounds("onboarding-finish").is_some());

        // Enter 在完成阶段 = 完成：写回配置、关闭并调用焦点归还回调。
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!harness.read_with(cx, |h, cx| h.onboarding.read(cx).is_visible()));
        let still_mounted = cx.update(|_, app| {
            harness
                .read(app)
                .onboarding
                .read(app)
                .is_mounted(std::time::Instant::now())
        });
        assert!(!still_mounted, "reduce_motion 下关闭应立即卸载");
        assert!(cx.debug_bounds("onboarding-panel").is_none());
        assert_eq!(dismissed.get(), 1);
        assert!(
            cx.update(|_, cx| {
                state_for_test
                    .read(cx)
                    .config_snapshot()
                    .onboarding
                    .is_completed()
            }),
            "完成后配置应记录 onboarding.completed = true"
        );

        // 配置是显隐的唯一真源：重置标记（如导入旧配置 / 重新查看引导）后
        // 覆盖层重新出现；跳过同样写回完成并关闭。
        cx.update(|_, cx| {
            state_for_test.update(cx, |state, cx| {
                let mut config = state.config_snapshot();
                config.onboarding.reset();
                state.replace_config(config, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(harness.read_with(cx, |h, cx| h.onboarding.read(cx).is_visible()));
        assert!(cx.debug_bounds("onboarding-panel").is_some());
        assert_eq!(
            harness.read_with(cx, |h, cx| h.onboarding.read(cx).stage()),
            OnboardingStage::Welcome,
            "重新展示时从欢迎页开始"
        );

        // 欢迎页按 Esc = 跳过：写回完成标记并关闭，同样触发焦点归还。
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!harness.read_with(cx, |h, cx| h.onboarding.read(cx).is_visible()));
        assert!(cx.debug_bounds("onboarding-panel").is_none());
        assert_eq!(dismissed.get(), 2);
        assert!(cx.update(|_, cx| {
            state_for_test
                .read(cx)
                .config_snapshot()
                .onboarding
                .is_completed()
        }));
    }
}
