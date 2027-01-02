//! 「对话」设置页：输入发送、底栏指示器、模型显示、消息显示、会话标题、看板与问答。
//!
//! 全部偏好即时写 `AppState`（内部防抖落盘），不设保存按钮。

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::Button,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
    v_flex, ActiveTheme as _, Icon, Sizable as _,
};
use gpui_kit::*;
use melody_core::{
    ChatSettings, ModelLinePart, ReplyCardsMode, RunningSendMode, SendKey, ToolExpandMode,
};

/// 「思考翻译模型」下拉选项（空值 = 跟随轻量任务模型 / 环境变量）。
const TRANSLATION_MODEL_CHOICES: [(&str, &str); 5] = [
    ("", "跟随轻量任务模型"),
    ("claude-3-5-haiku-latest", "Claude 3.5 Haiku"),
    ("gpt-4o-mini", "GPT-4o mini"),
    ("gemini-2.0-flash", "Gemini 2.0 Flash"),
    ("deepseek-chat", "DeepSeek Chat"),
];

use crate::app_state::AppState;
use crate::settings::{setting_row, settings_group, settings_segmented, SETTINGS_PAGE_GAP};
use crate::shell::workbench::{agent_icon, light_model};

/// 拖动重排模型显示片段时的拖拽载荷。
#[derive(Clone, Copy)]
struct ModelPartDrag {
    part: ModelLinePart,
    label: &'static str,
}

struct ModelPartDragPreview {
    label: &'static str,
}

impl Render for ModelPartDragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px(px(10.))
            .py(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_md()
            .text_size(px(12.))
            .text_color(theme.foreground)
            .child(self.label)
    }
}

/// 6 点 `2×3` 拖拽握把图标（对齐 Kettu `k-model-line__part`）。
fn grip_dots(color: Hsla) -> AnyElement {
    let dot = || div().size(px(2.)).rounded(px(1.)).bg(color);
    v_flex()
        .gap(px(2.))
        .flex_shrink_0()
        .child(h_flex().gap(px(2.)).child(dot()).child(dot()))
        .child(h_flex().gap(px(2.)).child(dot()).child(dot()))
        .child(h_flex().gap(px(2.)).child(dot()).child(dot()))
        .into_any_element()
}

/// 对话设置页。
pub struct ChatPage {
    app_state: Entity<AppState>,
    title_constraints_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl ChatPage {
    /// 构造对话页。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial = app_state.read(cx).chat_settings();
        let title_constraints_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder("始终使用简体中文，12 字以内，保留英文技术词");
            input.set_value(initial.session_title_constraints, window, cx);
            input
        });
        let title_sub = cx.subscribe(
            &title_constraints_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.update_settings(|s| s.session_title_constraints = value, cx);
                }
            },
        );
        let app_sub = cx.observe_in(&app_state, window, |_, _, _, cx| cx.notify());
        Self {
            app_state,
            title_constraints_input,
            _subscriptions: vec![app_sub, title_sub],
        }
    }

    /// 修改设置并落盘。
    fn update_settings(&mut self, change: impl FnOnce(&mut ChatSettings), cx: &mut Context<Self>) {
        let mut settings = self.app_state.read(cx).chat_settings();
        change(&mut settings);
        settings.sanitize();
        self.app_state
            .update(cx, |state, cx| state.set_chat_settings(settings, cx));
    }

    fn render_switch(
        id: &'static str,
        checked: bool,
        tooltip: &'static str,
        change: impl Fn(&mut ChatSettings, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> Switch {
        let page = cx.entity().downgrade();
        Switch::new(id)
            .checked(checked)
            .tooltip(tooltip)
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let change = &change;
                let _ = page.update(cx, |page, cx| {
                    page.update_settings(|settings| change(settings, checked), cx);
                });
            })
    }

    fn render_toggle_chip(
        id: &'static str,
        label: &'static str,
        active: bool,
        change: impl Fn(&mut ChatSettings, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = cx.entity().downgrade();
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let bg = if active {
            if is_dark {
                gpui::rgb(0x2c2c30).into()
            } else {
                theme.background
            }
        } else {
            theme.muted.alpha(if is_dark { 0.25 } else { 0.4 })
        };
        let border = if active {
            theme.border
        } else {
            theme.border.alpha(0.55)
        };
        let fg = if active {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        div()
            .id(id)
            .px(px(10.))
            .py(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(px(12.))
            .text_color(fg)
            .cursor_pointer()
            .hover(|s| s.border_color(theme.foreground.alpha(0.35)))
            .on_click(move |_, _, cx| {
                let next = !active;
                let change = &change;
                let _ = page.update(cx, |this, cx| {
                    this.update_settings(|s| change(s, next), cx);
                });
            })
            .child(if active {
                format!("✓ {label}")
            } else {
                label.to_string()
            })
            .into_any_element()
    }

    fn reorder_model_part(
        &mut self,
        dragged: ModelLinePart,
        target: ModelLinePart,
        cx: &mut Context<Self>,
    ) {
        if dragged == target {
            return;
        }
        self.update_settings(
            |s| {
                let mut order = s.model_line_order.clone();
                if let (Some(from), Some(to)) = (
                    order.iter().position(|p| *p == dragged),
                    order.iter().position(|p| *p == target),
                ) {
                    let item = order.remove(from);
                    order.insert(to, item);
                    s.model_line_order = order;
                }
            },
            cx,
        );
    }

    fn render_model_part_chip(
        part: ModelLinePart,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page_click = cx.entity().downgrade();
        let page_drop = cx.entity().downgrade();
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let bg = if active {
            if is_dark {
                gpui::rgb(0x2c2c30).into()
            } else {
                theme.background
            }
        } else {
            theme.muted.alpha(if is_dark { 0.22 } else { 0.36 })
        };
        let border = if active {
            theme.border
        } else {
            theme.border.alpha(0.55)
        };
        let hover_border = theme.foreground.alpha(0.35);
        let accent_border = theme.accent;
        let fg = if active {
            theme.foreground
        } else {
            theme.muted_foreground.alpha(0.72)
        };
        let grip_color = theme.muted_foreground.alpha(0.55);
        let id = match part {
            ModelLinePart::Model => "chat-model-part-model",
            ModelLinePart::Effort => "chat-model-part-effort",
            ModelLinePart::Source => "chat-model-part-source",
        };
        let label = part.label();
        let text = if active {
            format!("✓ {label}")
        } else {
            label.to_string()
        };

        h_flex()
            .id(id)
            .h(px(28.))
            .pl(px(6.))
            .pr(px(10.))
            .gap(px(5.))
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(px(12.))
            .font_weight(FontWeight(crate::theme_bridge::WEIGHT_MEDIUM))
            .text_color(fg)
            .cursor_grab()
            .hover(move |s| s.border_color(hover_border))
            .drag_over::<ModelPartDrag>(move |s, _, _, _| s.border_color(accent_border))
            .on_drag(ModelPartDrag { part, label }, |drag, _, _, cx| {
                cx.new(|_| ModelPartDragPreview { label: drag.label })
            })
            .on_drop(move |drag: &ModelPartDrag, _, cx| {
                let dragged = drag.part;
                let _ = page_drop.update(cx, |this, cx| {
                    this.reorder_model_part(dragged, part, cx);
                });
            })
            .on_click(move |_, _, cx| {
                let next = !active;
                let _ = page_click.update(cx, |this, cx| {
                    this.update_settings(
                        |s| match part {
                            ModelLinePart::Model => s.model_line_show_model = next,
                            ModelLinePart::Effort => s.model_line_show_effort = next,
                            ModelLinePart::Source => s.model_line_show_source = next,
                        },
                        cx,
                    );
                });
            })
            .child(grip_dots(grip_color))
            .child(text)
            .into_any_element()
    }

    fn render_send_key_tabs(&self, send_key: SendKey, cx: &mut Context<Self>) -> AnyElement {
        let selected = SendKey::ALL
            .iter()
            .position(|candidate| *candidate == send_key)
            .unwrap_or(0);
        let options = SendKey::ALL
            .iter()
            .map(|key| SharedString::from(key.title()))
            .collect();
        let page = cx.entity().downgrade();

        settings_segmented(
            "chat-send-key",
            options,
            selected,
            move |index, _, cx| {
                let send_key = SendKey::ALL.get(index).copied().unwrap_or_default();
                let _ = page.update(cx, |this, cx| {
                    this.update_settings(|settings| settings.send_key = send_key, cx);
                });
            },
            cx,
        )
    }

    fn render_running_send_tabs(
        &self,
        running_send: RunningSendMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = RunningSendMode::ALL
            .iter()
            .position(|candidate| *candidate == running_send)
            .unwrap_or(0);
        let options = RunningSendMode::ALL
            .iter()
            .map(|mode| SharedString::from(mode.title()))
            .collect();
        let page = cx.entity().downgrade();

        settings_segmented(
            "chat-running-send",
            options,
            selected,
            move |index, _, cx| {
                let running_send = RunningSendMode::ALL.get(index).copied().unwrap_or_default();
                let _ = page.update(cx, |this, cx| {
                    this.update_settings(|settings| settings.running_send = running_send, cx);
                });
            },
            cx,
        )
    }

    fn render_reply_cards_tabs(
        &self,
        reply_cards: ReplyCardsMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = ReplyCardsMode::ALL
            .iter()
            .position(|candidate| *candidate == reply_cards)
            .unwrap_or(0);
        let options = ReplyCardsMode::ALL
            .iter()
            .map(|mode| SharedString::from(mode.title()))
            .collect();
        let page = cx.entity().downgrade();

        settings_segmented(
            "chat-reply-cards",
            options,
            selected,
            move |index, _, cx| {
                let mode = ReplyCardsMode::ALL.get(index).copied().unwrap_or_default();
                let _ = page.update(cx, |this, cx| {
                    this.update_settings(|settings| settings.reply_cards = mode, cx);
                });
            },
            cx,
        )
    }

    fn render_tool_expand_tabs(&self, mode: ToolExpandMode, cx: &mut Context<Self>) -> AnyElement {
        let selected = ToolExpandMode::ALL
            .iter()
            .position(|candidate| *candidate == mode)
            .unwrap_or(0);
        let options = ToolExpandMode::ALL
            .iter()
            .map(|candidate| SharedString::from(candidate.title()))
            .collect();
        let page = cx.entity().downgrade();

        settings_segmented(
            "chat-tool-expand-mode",
            options,
            selected,
            move |index, _, cx| {
                let mode = ToolExpandMode::ALL.get(index).copied().unwrap_or_default();
                let _ = page.update(cx, |this, cx| {
                    this.update_settings(|settings| settings.set_tool_expand(mode), cx);
                });
            },
            cx,
        )
    }

    fn render_translation_model_dropdown(
        &self,
        current: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = current.trim().to_string();
        let trigger_label = TRANSLATION_MODEL_CHOICES
            .iter()
            .find(|(id, _)| *id == selected.as_str())
            .map(|(_, label)| (*label).to_string())
            .unwrap_or_else(|| {
                if selected.is_empty() {
                    "跟随轻量任务模型".to_string()
                } else {
                    selected.clone()
                }
            });
        let page = cx.entity().downgrade();
        Button::new("chat-thinking-translation-model")
            .outline()
            .small()
            .min_w(px(210.))
            .label(trigger_label)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let mut menu = TRANSLATION_MODEL_CHOICES
                    .iter()
                    .fold(menu, |menu, (id, label)| {
                        let page = page.clone();
                        let value = (*id).to_string();
                        let checked = *id == selected.as_str();
                        menu.item(PopupMenuItem::new(*label).checked(checked).on_click(
                            move |_, _, cx| {
                                let value = value.clone();
                                let _ = page.update(cx, |this, cx| {
                                    this.update_settings(
                                        |s| s.thinking_translation_model = value,
                                        cx,
                                    );
                                });
                            },
                        ))
                    });
                let is_custom = !selected.is_empty()
                    && !TRANSLATION_MODEL_CHOICES
                        .iter()
                        .any(|(id, _)| *id == selected.as_str());
                if is_custom {
                    let custom = selected.clone();
                    let page = page.clone();
                    menu = menu.item(PopupMenuItem::new(custom.clone()).checked(true).on_click(
                        move |_, _, cx| {
                            let custom = custom.clone();
                            let _ = page.update(cx, |this, cx| {
                                this.update_settings(|s| s.thinking_translation_model = custom, cx);
                            });
                        },
                    ));
                }
                menu
            })
            .into_any_element()
    }
}

impl Render for ChatPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.app_state.read(cx).chat_settings();
        let (is_dark, muted_color, muted_fg_color, accent_color, fg_color) = {
            let theme = cx.theme();
            (
                theme.mode.is_dark(),
                theme.muted,
                theme.muted_foreground,
                theme.accent,
                theme.foreground,
            )
        };
        let send_key_tabs = self.render_send_key_tabs(settings.send_key, cx);
        let running_send_tabs = self.render_running_send_tabs(settings.running_send, cx);
        let reply_cards_tabs = self.render_reply_cards_tabs(settings.reply_cards, cx);
        let restore_prompt_switch = Self::render_switch(
            "chat-restore-prompt-on-cancel",
            settings.restore_prompt_on_cancel,
            "停止输出后，若输入框为空则自动回填刚刚发送的提示词",
            |settings, checked| settings.restore_prompt_on_cancel = checked,
            cx,
        );
        let indicator_chips = h_flex()
            .gap(px(6.))
            .child(Self::render_toggle_chip(
                "chat-ind-context",
                "上下文用量",
                settings.indicator_context,
                |s, v| s.indicator_context = v,
                cx,
            ))
            .child(Self::render_toggle_chip(
                "chat-ind-quota",
                "模型配额",
                settings.indicator_quota,
                |s, v| s.indicator_quota = v,
                cx,
            ))
            .child(Self::render_toggle_chip(
                "chat-ind-cache",
                "缓存命中率",
                settings.indicator_cache,
                |s, v| s.indicator_cache = v,
                cx,
            ))
            .into_any_element();
        let model_chips = h_flex()
            .gap(px(6.))
            .children(settings.model_line_order.iter().copied().map(|part| {
                let active = match part {
                    ModelLinePart::Model => settings.model_line_show_model,
                    ModelLinePart::Effort => settings.model_line_show_effort,
                    ModelLinePart::Source => settings.model_line_show_source,
                };
                Self::render_model_part_chip(part, active, cx)
            }))
            .into_any_element();
        let preview_tokens = light_model::model_line_tokens(
            "Sonnet 5.5",
            Some("高"),
            Some("Anthropic"),
            Some("网关"),
            &settings,
        );
        let model_preview_row = h_flex()
            .w_full()
            .min_h(px(40.))
            .px(px(12.))
            .py(px(6.))
            .gap(px(10.))
            .items_center()
            .rounded(px(10.))
            .bg(muted_color.alpha(if is_dark { 0.24 } else { 0.34 }))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .text_color(muted_fg_color)
                    .child("预览"),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .child(agent_icon::agent_icon("claude-code", px(15.)))
                    .child({
                        let mut line = h_flex().items_center().gap(px(5.)).min_w_0();
                        for (idx, (part, text)) in preview_tokens.iter().enumerate() {
                            if idx > 0
                                && (*part == ModelLinePart::Source
                                    || preview_tokens[idx - 1].0 == ModelLinePart::Source)
                            {
                                line = line.child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(muted_fg_color)
                                        .child("·"),
                                );
                            }
                            let is_model = *part == ModelLinePart::Model;
                            line = line.child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight(if is_model {
                                        crate::theme_bridge::WEIGHT_MEDIUM
                                    } else {
                                        crate::theme_bridge::WEIGHT_NORMAL
                                    }))
                                    .text_color(if is_model {
                                        accent_color
                                    } else {
                                        muted_fg_color
                                    })
                                    .child(text.clone()),
                            );
                        }
                        line
                    })
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .with_size(px(13.))
                            .text_color(muted_fg_color),
                    ),
            )
            .into_any_element();
        let source_style_tabs = {
            let page = cx.entity().downgrade();
            settings_segmented(
                "chat-model-source-style",
                vec!["最近一家".into(), "写全".into()],
                usize::from(settings.model_line_full_source),
                move |index, _, cx| {
                    let full = index == 1;
                    let _ = page.update(cx, |this, cx| {
                        this.update_settings(|s| s.model_line_full_source = full, cx);
                    });
                },
                cx,
            )
        };
        let prompt_suggestions_switch = Self::render_switch(
            "chat-prompt-suggestions",
            settings.prompt_suggestions,
            "一轮结束后在空输入框提示下一句，按 Tab 填入（需配置轻量模型 API Key）",
            |settings, checked| settings.prompt_suggestions = checked,
            cx,
        );
        let thinking_tabs = {
            let page = cx.entity().downgrade();
            settings_segmented(
                "chat-thinking-expanded",
                vec!["折叠".into(), "展开".into()],
                usize::from(settings.thinking_expanded),
                move |index, _, cx| {
                    let expanded = index == 1;
                    let _ = page.update(cx, |this, cx| {
                        this.update_settings(|s| s.thinking_expanded = expanded, cx);
                    });
                },
                cx,
            )
        };
        let auto_translate_switch = Self::render_switch(
            "chat-auto-translate-thoughts",
            settings.auto_translate_thoughts,
            "非中文思考完成后自动翻译（需配置轻量模型 API Key）",
            |settings, checked| settings.auto_translate_thoughts = checked,
            cx,
        );
        let outline_summaries_switch = Self::render_switch(
            "chat-outline-summaries",
            settings.outline_summaries,
            "打开大纲时自动为无标题的助手回复提取精简摘要",
            |settings, checked| settings.outline_summaries = checked,
            cx,
        );
        let web_link_previews_switch = Self::render_switch(
            "chat-web-link-previews",
            settings.web_link_previews,
            "回复中的公开链接自动加载标题与摘要（拦截内网与回环地址）",
            |settings, checked| settings.web_link_previews = checked,
            cx,
        );
        let width_tabs = {
            let page = cx.entity().downgrade();
            settings_segmented(
                "chat-full-width",
                vec!["标准".into(), "宽版".into()],
                usize::from(settings.full_width),
                move |index, _, cx| {
                    let full = index == 1;
                    let _ = page.update(cx, |this, cx| {
                        this.update_settings(|s| s.full_width = full, cx);
                    });
                },
                cx,
            )
        };
        let new_session_board_switch = Self::render_switch(
            "chat-new-session-board",
            settings.new_session_board,
            "新建会话时自动展开右侧悬浮看板",
            |settings, checked| settings.new_session_board = checked,
            cx,
        );
        let tool_expand_tabs = self.render_tool_expand_tabs(settings.effective_tool_expand(), cx);
        let translation_model_dropdown =
            self.render_translation_model_dropdown(&settings.thinking_translation_model, cx);
        let auto_collapse_switch = Self::render_switch(
            "chat-auto-collapse-after-turn",
            settings.auto_collapse_after_turn,
            "回合结束后自动折叠未设为默认展开的思考与工具卡片",
            |settings, checked| settings.auto_collapse_after_turn = checked,
            cx,
        );
        let code_wrap_switch = Self::render_switch(
            "chat-code-block-wrap",
            settings.code_block_wrap,
            "开启后长代码行自动折行；关闭时保持横向滚动",
            |settings, checked| settings.code_block_wrap = checked,
            cx,
        );
        let code_expand_switch = Self::render_switch(
            "chat-code-block-expand",
            settings.code_block_expand,
            "超过 20 行的代码块默认展开；单个代码块仍可手动收起",
            |settings, checked| settings.code_block_expand = checked,
            cx,
        );
        let session_titles_switch = Self::render_switch(
            "chat-session-titles",
            settings.session_titles,
            "新会话发出首条消息时自动生成标题（不覆盖手动重命名）",
            |settings, checked| settings.session_titles = checked,
            cx,
        );
        let localize_titles_switch = Self::render_switch(
            "chat-localize-upstream-titles",
            settings.localize_upstream_titles,
            "中文界面下将上游推送的英文标题转为中文，不覆盖手动重命名",
            |settings, checked| settings.localize_upstream_titles = checked,
            cx,
        );
        let guided_questions_switch = Self::render_switch(
            "chat-guided-questions",
            settings.guided_questions,
            "多题提问卡中选中单选题选项后自动前进到下一题",
            |settings, checked| settings.guided_questions = checked,
            cx,
        );
        let page = v_flex()
            .id("chat-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "输入框",
                Some("控制输入框的发送快捷键、运行中策略、用量指示器与模型显示"),
                vec![
                    setting_row("发送快捷键", "按 Shift+Enter 换行", send_key_tabs, cx),
                    setting_row(
                        "运行中发送消息",
                        "回合尚未结束时再发消息：先加入队列或尝试立即插话",
                        running_send_tabs,
                        cx,
                    ),
                    setting_row(
                        "打断输出后回填上一条提示词到输入框",
                        "停止输出后若输入框为空，把刚发的提示词放回输入框",
                        restore_prompt_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "底栏用量指示器",
                        "选择会话底栏常驻显示的实时用量指示项",
                        indicator_chips,
                        cx,
                    ),
                    v_flex()
                        .w_full()
                        .gap(px(10.))
                        .child(setting_row(
                            "模型显示",
                            "拖动换顺序，点一下隐藏或显示。@ 提及、工作流步骤等写模型的地方也照这个来。",
                            model_chips,
                            cx,
                        ))
                        .child(model_preview_row)
                        .into_any_element(),
                    setting_row(
                        "来源写法",
                        "经过网关时，写全为「网关 · 上游」；没有网关的两种一样",
                        source_style_tabs,
                        cx,
                    ),
                    setting_row(
                        "建议下一条消息",
                        "一轮结束后在空输入框提示下一句，按 Tab 填入（需配置 API Key）",
                        prompt_suggestions_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group(
                "消息显示",
                Some("控制思考、翻译、工具卡片、大纲摘要、内联卡片、链接预览与代码块"),
                vec![
                    setting_row(
                        "思考过程默认状态",
                        "推理与思考块在对话中默认折叠还是展开",
                        thinking_tabs,
                        cx,
                    ),
                    setting_row(
                        "思考翻译模型",
                        "用于翻译思考摘要的模型。默认跟随轻量任务模型。",
                        translation_model_dropdown,
                        cx,
                    ),
                    setting_row(
                        "自动翻译思考内容",
                        "英文思考完成后自动翻译为简体中文（需配置 API Key）",
                        auto_translate_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "工具调用默认展开",
                        "对话中哪些工具调用默认展开。",
                        tool_expand_tabs,
                        cx,
                    ),
                    setting_row(
                        "回合完成后自动折叠中间步骤",
                        "回合完成后自动折叠思考与工具卡片（默认展开项会保留）",
                        auto_collapse_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "在大纲中总结消息",
                        "打开大纲时自动为无标题回复生成精简摘要",
                        outline_summaries_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "对话中的卡片",
                        "把回复中的 ui 围栏块渲染为图表、指标卡或清单",
                        reply_cards_tabs,
                        cx,
                    ),
                    setting_row(
                        "自动网页链接预览",
                        "回复中的公开链接自动加载标题与摘要；关闭后不发后台请求",
                        web_link_previews_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "会话宽度",
                        "标准 880 px 居中；宽版铺满主区（两侧留边距）",
                        width_tabs,
                        cx,
                    ),
                    setting_row(
                        "代码块默认自动换行",
                        "开启后长代码行自动折行显示；关闭时保持横向滚动",
                        code_wrap_switch.into_any_element(),
                        cx,
                    ),
                    setting_row(
                        "长代码块默认展开",
                        "超过 20 行的代码块默认展开，单个代码块仍可手动收起",
                        code_expand_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group(
                "会话标题",
                Some("控制自动命名、日期占位符与英文标题中文化"),
                vec![
                    setting_row(
                        "为新会话生成标题",
                        "首条消息发出时自动为占位标题命名（不覆盖手动重命名）",
                        session_titles_switch.into_any_element(),
                        cx,
                    ),
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(fg_color)
                                .child("会话标题命名约束（可选）"),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(muted_fg_color)
                                .child("附加到自动命名规则中，支持当天日期占位符：{{YYYY}}、{{MM}}、{{DD}}、{{YYYY-MM-DD}}、{{YYYYMMDD}}、{{MMDD}}"),
                        )
                        .child(Input::new(&self.title_constraints_input))
                        .into_any_element(),
                    setting_row(
                        "自动本地化上游英文标题",
                        "中文界面下将常见英文标题前缀转为中文，不覆盖手动重命名",
                        localize_titles_switch.into_any_element(),
                        cx,
                    ),
                ],
                cx,
            ))
            .child(settings_group(
                "看板",
                Some("控制新会话右侧看板的初始显示"),
                vec![setting_row(
                    "新建会话默认打开看板",
                    "创建新会话时自动展开右侧悬浮看板",
                    new_session_board_switch.into_any_element(),
                    cx,
                )],
                cx,
            ))
            .child(settings_group(
                "问答",
                Some("控制结构化多题提问卡的作答交互"),
                vec![setting_row(
                    "单选后自动到下一题",
                    "选好单选题选项后自动跳到下一题",
                    guided_questions_switch.into_any_element(),
                    cx,
                )],
                cx,
            ));
        // 布局测试用：仅在 test 构建记录边界（与工作台的 `probe` 同一做法）。
        #[cfg(test)]
        let page = page.debug_selector(|| "chat-page".to_string());
        page
    }
}
