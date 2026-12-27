//! 结构化提问卡片的纯逻辑模型：多步导航、答项草稿、答案映射与有限步进动效。
//!
//! 这里不碰 GPUI：所有状态都能直接单测，`view.rs` 只负责把 [`QuestionDeck`]
//! 画成卡片并把按钮 / 键盘事件转成状态转换。

use std::time::Instant;

use agents_acp::protocol::{question_answer_content, Question, QuestionAction, QuestionAnswer};
use agents_acp::RpcId;
use serde_json::{Map, Value};

use crate::motion::{ease_out, ease_standard, DURATION_OPEN, DURATION_STANDARD};

/// 卡片入场位移（px）。
const ENTER_RISE: f32 = 6.0;
/// 相邻两步切换的水平位移（px）：前进从右推入、后退从左侧回退。
const STEP_SLIDE: f32 = 12.0;

/// 引擎 `QuestionRequest` 的视图模型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionCard {
    /// 提问请求 id（回写时原样带回）。
    pub request_id: RpcId,
    /// 卡片标题（表单 message，缺省为第一题标题）。
    pub title: String,
    /// 表单顶部说明文字（可能为空）。
    pub message: String,
    /// 题目列表（至少一题）。
    pub questions: Vec<Question>,
}

/// 一题的作答草稿：选中的选项下标（多选按升序）+ 自定义文本。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionDraft {
    /// 选中的选项下标。
    pub selected: Vec<usize>,
    /// 自定义文本 / 自由文本。
    pub text: String,
}

/// 一步切换的当前视觉采样。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepVisual {
    /// 0 → 1 的进度（透明度用）。
    pub progress: f32,
    /// 水平偏移（px），前进为正、后退为负、静止为 0。
    pub offset: f32,
    /// 是否仍在播放（调用方需要再请求一帧）。
    pub running: bool,
}

impl StepVisual {
    fn settled() -> Self {
        Self {
            progress: 1.0,
            offset: 0.0,
            running: false,
        }
    }
}

/// 一张待回答的提问卡的多步状态机。
#[derive(Clone, Debug)]
pub struct QuestionDeck {
    /// 卡片内容。
    pub card: QuestionCard,
    /// 当前题号（0 起）。
    pub step: usize,
    /// 每题一份草稿；切题时保留。
    pub drafts: Vec<QuestionDraft>,
    /// 刚创建的时刻（入场动效用）。
    entered_at: Instant,
    /// 最近一次切题的 `(开始时刻, 方向)`；`None` 表示已静止。
    step_motion: Option<(Instant, i8)>,
}

impl QuestionDeck {
    /// 用当前时刻创建（生产路径）。
    pub fn new(card: QuestionCard) -> Self {
        Self::new_at(card, Instant::now())
    }

    /// 用指定时刻创建（单测可复现入场动效）。
    pub fn new_at(card: QuestionCard, now: Instant) -> Self {
        let drafts = vec![QuestionDraft::default(); card.questions.len()];
        Self {
            card,
            step: 0,
            drafts,
            entered_at: now,
            step_motion: None,
        }
    }

    /// 题目总数（步数）。
    pub fn total_steps(&self) -> usize {
        self.card.questions.len()
    }

    /// 当前题。
    pub fn current_question(&self) -> Option<&Question> {
        self.card.questions.get(self.step)
    }

    /// 当前题草稿。
    pub fn draft(&self) -> Option<&QuestionDraft> {
        self.drafts.get(self.step)
    }

    /// 是否第一步。
    pub fn is_first(&self) -> bool {
        self.step == 0
    }

    /// 是否最后一步。
    pub fn is_last(&self) -> bool {
        self.step + 1 >= self.card.questions.len()
    }

    /// 「第 N / M 题」文案。
    pub fn step_label(&self) -> String {
        format!("{} / {}", self.step + 1, self.total_steps())
    }

    /// 当前题是否已有有效回答。
    pub fn current_answered(&self) -> bool {
        let (Some(question), Some(draft)) = (self.current_question(), self.draft()) else {
            return false;
        };
        question.is_answered(&QuestionAnswer {
            question: self.step,
            choices: draft.selected.clone(),
            text: draft.text.clone(),
        })
    }

    /// 当前题能否前进（必答题未答时不能）。
    pub fn can_advance(&self) -> bool {
        self.current_question()
            .is_some_and(|question| !question.required || self.current_answered())
    }

    /// 第一道尚未作答的必答题（按题号顺序）。
    pub fn first_incomplete_required(&self) -> Option<usize> {
        self.card
            .questions
            .iter()
            .enumerate()
            .find_map(|(index, question)| {
                if !question.required {
                    return None;
                }
                let draft = self.drafts.get(index).cloned().unwrap_or_default();
                let answered = question.is_answered(&QuestionAnswer {
                    question: index,
                    choices: draft.selected,
                    text: draft.text,
                });
                (!answered).then_some(index)
            })
    }

    /// 整张表单能否提交 Accept（必答题全答且至少有一个可发送字段）。
    pub fn can_submit(&self) -> bool {
        self.submit_content().is_some()
    }

    /// 不能提交时的原因（界面提示用）；能提交时返回 `None`。
    pub fn submit_blocker(&self) -> Option<String> {
        if let Some(step) = self.first_incomplete_required() {
            return Some(format!("第 {} 题为必答题", step + 1));
        }
        if self.submit_content().is_none() {
            return Some("至少回答一题后再提交".to_string());
        }
        None
    }

    /// 选中（或取消选中）某题的某个选项。
    pub fn select(&mut self, option: usize) {
        let Some(question) = self.current_question() else {
            return;
        };
        if option >= question.options.len() {
            return;
        }
        let multi = question.multi_select;
        let single_other_option = !multi && question.other_value.is_some();
        let Some(draft) = self.drafts.get_mut(self.step) else {
            return;
        };
        if multi {
            if let Some(position) = draft.selected.iter().position(|&index| index == option) {
                draft.selected.remove(position);
            } else {
                draft.selected.push(option);
                draft.selected.sort_unstable();
            }
        } else {
            draft.selected = vec![option];
            if single_other_option {
                draft.text.clear();
            }
        }
    }

    /// 写入第 `step` 题的自定义文本（供输入框同步）。
    pub fn set_text_at(&mut self, step: usize, text: String) {
        let Some(question) = self.card.questions.get(step) else {
            return;
        };
        let single_other_option = !question.multi_select && question.other_value.is_some();
        if let Some(draft) = self.drafts.get_mut(step) {
            if single_other_option && !text.trim().is_empty() {
                draft.selected.clear();
            }
            draft.text = text;
        }
    }

    /// 切到下一步；最后一步或必答题未答时返回 `false`。
    pub fn next(&mut self, now: Instant, reduce_motion: bool) -> bool {
        if self.is_last() || !self.can_advance() {
            return false;
        }
        self.step += 1;
        self.mark_step_change(1, now, reduce_motion);
        true
    }

    /// 回到上一步；已在第一步时返回 `false`。
    pub fn back(&mut self, now: Instant, reduce_motion: bool) -> bool {
        if self.is_first() {
            return false;
        }
        self.step -= 1;
        self.mark_step_change(-1, now, reduce_motion);
        true
    }

    /// 直接跳到某一步（点击步骤指示）。
    ///
    /// 向前跳会被未作答的必答题拦住：目标是超过它时改为落在第一道未答
    /// 必答题上，保证界面上始终处在最先需要补答的那一题，不会跳过必答项。
    /// 向后跳总是允许（保留已答项）。
    pub fn go_to(&mut self, step: usize, now: Instant, reduce_motion: bool) -> bool {
        let total = self.total_steps();
        if total == 0 || step >= total || step == self.step {
            return false;
        }
        let target = if step > self.step {
            match self
                .first_incomplete_required()
                .filter(|&required| required < step)
            {
                Some(required) => required,
                None => step,
            }
        } else {
            step
        };
        if target == self.step {
            return false;
        }
        let direction = if target > self.step { 1 } else { -1 };
        self.step = target;
        self.mark_step_change(direction, now, reduce_motion);
        true
    }

    fn mark_step_change(&mut self, direction: i8, now: Instant, reduce_motion: bool) {
        self.step_motion = if reduce_motion {
            None
        } else {
            Some((now, direction))
        };
    }

    /// 当前步进过渡的视觉采样；`reduce_motion` 下瞬切到位且不调度帧。
    pub fn step_visual(&self, now: Instant, reduce_motion: bool) -> StepVisual {
        if reduce_motion {
            return StepVisual::settled();
        }
        let Some((started_at, direction)) = self.step_motion else {
            return StepVisual::settled();
        };
        let elapsed = now.saturating_duration_since(started_at);
        if elapsed >= DURATION_OPEN {
            return StepVisual::settled();
        }
        let linear = elapsed.as_secs_f32() / DURATION_OPEN.as_secs_f32();
        let eased = ease_standard(linear);
        StepVisual {
            progress: eased,
            offset: f32::from(direction) * STEP_SLIDE * (1.0 - eased),
            running: true,
        }
    }

    /// 卡片入场进度（0 → 1）与是否仍在播放；`reduce_motion` 下瞬切到位。
    pub fn entrance_visual(&self, now: Instant, reduce_motion: bool) -> StepVisual {
        if reduce_motion {
            return StepVisual::settled();
        }
        let elapsed = now.saturating_duration_since(self.entered_at);
        if elapsed >= DURATION_STANDARD {
            return StepVisual::settled();
        }
        let linear = elapsed.as_secs_f32() / DURATION_STANDARD.as_secs_f32();
        let eased = ease_out(linear);
        StepVisual {
            progress: eased,
            offset: ENTER_RISE * (1.0 - eased),
            running: true,
        }
    }

    /// 当前全部题目的答项（按题号顺序）。
    pub fn answers(&self) -> Vec<QuestionAnswer> {
        self.drafts
            .iter()
            .enumerate()
            .map(|(index, draft)| QuestionAnswer {
                question: index,
                choices: draft.selected.clone(),
                text: draft.text.clone(),
            })
            .collect()
    }

    /// 提交时映射成表单 `content`；必答题未答或没有可发送字段时返回 `None`。
    pub fn submit_content(&self) -> Option<Map<String, Value>> {
        question_answer_content(&self.card.questions, &self.answers())
    }

    /// 每题一行摘要（提交后记进聊天流的回答记录）。
    pub fn answer_summary_lines(&self) -> Vec<String> {
        self.card
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let draft = self.drafts.get(index).cloned().unwrap_or_default();
                let mut parts: Vec<String> = Vec::new();
                if !question.options.is_empty() {
                    let labels: Vec<String> = draft
                        .selected
                        .iter()
                        .filter_map(|&choice| question.options.get(choice))
                        .map(|option| option.label.clone())
                        .collect();
                    if !labels.is_empty() {
                        parts.push(labels.join("、"));
                    }
                }
                let text = draft.text.trim();
                if !text.is_empty() {
                    if question.options.is_empty() {
                        parts.push(text.to_string());
                    } else {
                        parts.push(format!("其他：{text}"));
                    }
                }
                if parts.is_empty() {
                    parts.push("未回答".to_string());
                }
                format!("{}：{}", question.title, parts.join("；"))
            })
            .collect()
    }

    /// 提交 / 拒绝 / 取消后的聊天记录摘要。
    pub fn summary(&self, action: QuestionAction) -> String {
        let status = match action {
            QuestionAction::Accept => "已提交提问",
            QuestionAction::Decline => "已拒绝提问",
            QuestionAction::Cancel => "已取消提问",
        };
        if action == QuestionAction::Accept {
            format!(
                "{status}「{}」：{}",
                self.card.title,
                self.answer_summary_lines().join("；")
            )
        } else {
            format!("{status}「{}」", self.card.title)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use agents_acp::protocol::parse_question_form;
    use std::time::Duration;

    fn deck_at(schema: Value, now: Instant) -> QuestionDeck {
        let questions = parse_question_form(&schema).expect("schema 应解析成功");
        QuestionDeck::new_at(
            QuestionCard {
                request_id: RpcId::Number(7),
                title: "请回答".to_string(),
                message: "请回答".to_string(),
                questions,
            },
            now,
        )
    }

    fn deck(schema: Value) -> QuestionDeck {
        deck_at(schema, Instant::now())
    }

    fn schema() -> Value {
        serde_json::json!({
            "type": "object",
            "required": ["q1"],
            "properties": {
                "q1": {
                    "type": "string",
                    "title": "选一个",
                    "oneOf": [
                        { "const": "a", "title": "甲", "description": "选项甲" },
                        { "const": "b", "title": "乙" }
                    ]
                },
                "q2": {
                    "type": "array",
                    "title": "多选",
                    "items": {
                        "anyOf": [
                            { "const": "x", "title": "X" },
                            { "const": "y", "title": "Y" }
                        ]
                    }
                },
                "q3": { "type": "string", "title": "补充说明" }
            }
        })
    }

    #[test]
    fn multi_step_navigation_preserves_previous_answers() {
        let now = Instant::now();
        let mut deck = deck(schema());
        assert!(deck.is_first() && !deck.is_last());
        assert_eq!(deck.step_label(), "1 / 3");
        assert!(!deck.can_advance(), "必答题未答不能前进");
        assert!(!deck.next(now, false));

        deck.select(1);
        assert_eq!(
            deck.draft().map(|d| d.selected.clone()),
            Some(vec![1]),
            "单选替换"
        );
        assert!(deck.can_advance());
        assert!(deck.next(now, false));
        assert_eq!(deck.step_label(), "2 / 3");

        deck.select(0);
        deck.select(1);
        deck.select(0);
        assert_eq!(
            deck.draft().map(|d| d.selected.clone()),
            Some(vec![1]),
            "多选可取消，保持升序"
        );
        assert!(deck.next(now, false));
        assert_eq!(deck.step_label(), "3 / 3");

        deck.set_text_at(2, "最后补充".to_string());
        assert!(deck.back(now, false));
        assert_eq!(
            deck.draft().map(|d| d.selected.clone()),
            Some(vec![1]),
            "返回上一步保留选择"
        );
        assert!(deck.back(now, false));
        assert_eq!(
            deck.draft().map(|d| d.selected.clone()),
            Some(vec![1]),
            "返回第一步保留选择"
        );
        assert!(!deck.back(now, false), "已在第一步");

        assert!(deck.go_to(2, now, false));
        assert_eq!(deck.step, 2);
        assert_eq!(
            deck.draft().map(|d| d.text.clone()),
            Some("最后补充".to_string()),
            "前进到下一步保留文本"
        );
    }

    #[test]
    fn required_options_gate_each_step_and_content_mapping() {
        let mut deck = deck(schema());
        deck.select(0);
        deck.next(Instant::now(), true);
        deck.select(1);
        deck.select(0);
        deck.next(Instant::now(), true);
        deck.set_text_at(2, " 补充 ".to_string());
        let content = deck.submit_content().expect("所有必答已答");
        assert_eq!(content.get("q1"), Some(&serde_json::json!("a")));
        assert_eq!(content.get("q2"), Some(&serde_json::json!(["x", "y"])));
        assert_eq!(content.get("q3"), Some(&serde_json::json!("补充")));
    }

    #[test]
    fn single_other_option_text_overrides_selection() {
        let mut deck = deck(serde_json::json!({
            "type": "object",
            "properties": {
                "q1": {
                    "type": "string",
                    "title": "选一个",
                    "oneOf": [
                        { "const": "a", "title": "A" },
                        { "const": "other", "title": "其他" }
                    ]
                },
                "q1_other": { "type": "string" }
            }
        }));
        assert_eq!(deck.current_question().map(|q| q.options.len()), Some(1));
        deck.select(0);
        deck.set_text_at(0, "自定义".to_string());
        assert!(
            deck.draft().is_some_and(|d| d.selected.is_empty()),
            "输入其他清掉选项"
        );
        let content = deck.submit_content().expect("有文本回答");
        assert_eq!(content.get("q1"), Some(&serde_json::json!("other")));
        assert_eq!(content.get("q1_other"), Some(&serde_json::json!("自定义")));

        deck.select(0);
        assert_eq!(
            deck.draft().map(|d| d.text.clone()),
            Some(String::new()),
            "重新选项清掉自定义文本"
        );
    }

    #[test]
    fn summary_records_answers_and_non_accept_outcomes() {
        let mut deck = deck(schema());
        deck.select(0);
        deck.next(Instant::now(), true);
        deck.select(1);
        deck.next(Instant::now(), true);
        deck.set_text_at(2, "文本".to_string());
        let summary = deck.summary(QuestionAction::Accept);
        assert!(summary.contains("已提交提问"), "{summary}");
        assert!(summary.contains("选一个：甲"), "{summary}");
        assert!(summary.contains("多选：Y"), "{summary}");
        assert!(summary.contains("补充说明：文本"), "{summary}");
        assert_eq!(
            deck.summary(QuestionAction::Decline),
            "已拒绝提问「请回答」"
        );
        assert_eq!(deck.summary(QuestionAction::Cancel), "已取消提问「请回答」");
    }

    #[test]
    fn forward_jumps_cannot_skip_incomplete_required_steps() {
        let now = Instant::now();
        let mut deck = deck(schema());
        // q1 必答未答：点第 3 题不前进。
        assert!(!deck.go_to(2, now, false));
        assert_eq!(deck.step, 0);
        deck.select(0);
        // q2 是必答题时，跳到第 3 题会先落在第 2 题。
        deck.card.questions[1].required = true;
        assert!(deck.go_to(2, now, false));
        assert_eq!(deck.step, 1, "应停在第一道未答必答题");
        // q2 必答未答：再点第 3 题仍停在原地。
        assert!(!deck.go_to(2, now, false));
        deck.select(0);
        assert!(deck.go_to(2, now, false));
        assert_eq!(deck.step, 2);
        // 向后跳总允许，再向前跳时必答已答可直达。
        assert!(deck.go_to(0, now, false));
        assert!(deck.go_to(2, now, false));
        assert_eq!(deck.step, 2);
    }

    #[test]
    fn submit_requires_full_required_answers_and_at_least_one_answer() {
        let mut full = deck(schema());
        full.select(0);
        full.next(Instant::now(), true);
        full.select(0);
        full.next(Instant::now(), true);
        assert!(full.can_submit());
        assert!(full.submit_blocker().is_none());
        assert!(full.submit_content().is_some());
        // 必答题未答：不能提交，原因指向第 1 题。
        let mut rejected = full.clone();
        rejected.drafts[0].selected.clear();
        assert!(!rejected.can_submit());
        assert!(rejected
            .submit_blocker()
            .is_some_and(|reason| reason.contains("第 1 题")));

        // 全可选题且一题未答：明确不能空提交，并给出原因；答一题后可提交。
        let mut optional = deck(serde_json::json!({
            "type": "object",
            "properties": {
                "q1": { "type": "string", "title": "可选题一" },
                "q2": { "type": "string", "title": "可选题二" }
            }
        }));
        assert!(optional.can_advance(), "可选题可前进");
        assert!(!optional.can_submit(), "全空可选题不能直接提交");
        assert_eq!(
            optional.submit_blocker().as_deref(),
            Some("至少回答一题后再提交")
        );
        optional.set_text_at(0, "有内容".to_string());
        assert!(optional.can_submit());
        assert!(optional.submit_blocker().is_none());
        assert_eq!(
            optional.submit_content(),
            Some(
                [("q1".to_string(), serde_json::json!("有内容"))]
                    .into_iter()
                    .collect()
            )
        );
    }

    #[test]
    fn step_and_entrance_motion_are_finite_and_reduce_motion_snaps() {
        let start = Instant::now();
        let mut deck = deck_at(schema(), start);
        deck.select(0);
        // reduce_motion：切步瞬间到位，不再调度帧。
        assert!(deck.next(start, true));
        let visual = deck.step_visual(start + Duration::from_millis(1), true);
        assert_eq!(visual, StepVisual::settled());

        assert!(deck.back(start, false));
        let midway = deck.step_visual(start + Duration::from_millis(40), false);
        assert!(midway.running && midway.progress > 0.0 && midway.progress < 1.0);
        assert!(midway.offset < 0.0, "后退从左侧回退");
        let done = deck.step_visual(start + DURATION_OPEN, false);
        assert_eq!(done, StepVisual::settled());
        assert!(!done.running, "有限时长播完即停");

        // 入场同样有限：到时归位并停止调度。
        let entering = deck.entrance_visual(start + Duration::from_millis(20), false);
        assert!(entering.running && entering.progress < 1.0);
        let entered =
            deck.entrance_visual(start + DURATION_STANDARD + Duration::from_millis(1), false);
        assert_eq!(entered, StepVisual::settled());
        let reduced = deck.entrance_visual(start, true);
        assert_eq!(reduced, StepVisual::settled());
    }
}
