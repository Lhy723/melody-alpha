//! 「外观」设置页（图二同款）。
//!
//! 六项核心设置全部实时生效，并且都只通过 [`crate::settings::apply_appearance`]
//! 这一个收口写盘 + 刷新 `cx.theme()`：
//!
//! 1. 颜色模式：三张微型桌面预览卡（跟随系统 / 浅色 / 深色）；
//! 2. 主题预设：导入 / 复制主题 JSON + 内置预设下拉；
//! 3. 强调色：带色标的胶囊下拉；
//! 4. 背景色 / 前景色：带色块的 Hex 输入，非法输入保留上一合法值并给出中文提示；
//! 5. 字体：下拉写进 `Theme::font_family`；
//! 6. 高级区：左侧栏毛玻璃开关 + 侧栏透明度滑块，右侧「重置为默认设置」。
//!
//! 视图层不出现任何字面色值：预览卡的配色来自 `melody_core` 的预设色板，
//! 其余全部走 `cx.theme()` 的语义 Token。

use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    clipboard::Clipboard,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    switch::Switch,
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    StyledExt as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::{
    accent_name, font_label, normalize_hex, AppearanceSettings, ThemeDocument, ThemeMode,
    ThemePreset, ACCENT_PRESETS, FONT_CHOICES, SIDEBAR_OPACITY_MAX, SIDEBAR_OPACITY_MIN,
    THEME_PRESETS,
};

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::settings::{
    apply_appearance, hint_line, setting_row, setting_row_stacked, settings_group,
};
use crate::theme_bridge::{self, preview_palette, PreviewPalette};

/// 颜色模式预览卡宽度。
const MODE_CARD_WIDTH: Pixels = px(118.);
/// 颜色模式预览卡里的桌面缩略图高度。
const MODE_PREVIEW_HEIGHT: Pixels = px(54.);
/// 缩略图里左侧栏的宽度。
const PREVIEW_SIDEBAR_WIDTH: Pixels = px(13.);

/// 需要做 Hex 校验的色值字段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HexSlot {
    /// 主卡片背景色。
    Background,
    /// 主文字前景色。
    Foreground,
}

impl HexSlot {
    /// 中文标题（用于提示文案）。
    fn title(self) -> &'static str {
        match self {
            Self::Background => "背景色",
            Self::Foreground => "前景色",
        }
    }
}

/// 外观设置页。
pub struct AppearancePage {
    app_state: Entity<AppState>,
    background_hex: Entity<InputState>,
    foreground_hex: Entity<InputState>,
    background_error: Option<SharedString>,
    foreground_error: Option<SharedString>,
    sidebar_opacity: Entity<SliderState>,
    import_json: Entity<InputState>,
    import_open: bool,
    import_error: Option<SharedString>,
    import_notice: Option<SharedString>,
    advanced_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl AppearancePage {
    /// 构造外观页，并把各控件的初始值同步成当前外观。
    pub fn new(app_state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = app_state.read(cx).appearance().clone();
        // 输入框展示的是「当前实际生效」的色值：未自定义时从预设色板按当前
        // 明暗动态解析，绝不能把浅色值写死在深色界面里。
        let dark = theme_bridge::resolve_component_mode(appearance.mode, cx).is_dark();
        let preset = appearance.resolved_preset();
        let background_value = appearance.background(dark).to_string();
        let foreground_value = appearance.foreground(dark).to_string();

        let background_hex = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(preset.palette(false).background)
                .default_value(background_value)
        });
        let foreground_hex = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(preset.palette(false).foreground)
                .default_value(foreground_value)
        });
        let import_json = cx.new(|cx| {
            InputState::new(window, cx).placeholder(r##"{"colors":{"background":"#FFFFFF",…}}"##)
        });
        let sidebar_opacity = cx.new(|_| {
            SliderState::new()
                .min(SIDEBAR_OPACITY_MIN)
                .max(SIDEBAR_OPACITY_MAX)
                .step(0.01)
                .default_value(appearance.sidebar_opacity)
        });

        let mut subscriptions = vec![
            cx.subscribe(&background_hex, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.on_hex_changed(HexSlot::Background, cx);
                }
            }),
            cx.subscribe(&foreground_hex, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.on_hex_changed(HexSlot::Foreground, cx);
                }
            }),
            cx.subscribe(&sidebar_opacity, |this, _, event: &SliderEvent, cx| {
                if matches!(event, SliderEvent::Change(_) | SliderEvent::Release(_)) {
                    this.on_opacity_changed(cx);
                }
            }),
        ];

        // 「跟随系统」时，系统浅/深色切换要立刻重建整套主题。
        let page = cx.weak_entity();
        subscriptions.push(window.observe_window_appearance(move |window, cx| {
            let _ = page.update(cx, |page, cx| page.resync_system_mode(window, cx));
        }));

        Self {
            app_state,
            background_hex,
            foreground_hex,
            background_error: None,
            foreground_error: None,
            sidebar_opacity,
            import_json,
            import_open: false,
            import_error: None,
            import_notice: None,
            advanced_open: false,
            _subscriptions: subscriptions,
        }
    }

    /// 系统外观变化时的回调：只有「跟随系统」才需要重新解析颜色模式。
    fn resync_system_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = self.app_state.read(cx).appearance().clone();
        if appearance.mode != ThemeMode::System {
            return;
        }
        theme_bridge::apply_component_theme(&appearance, cx);
        // 未自定义的前/背景色要随系统明暗在输入框里同步更新。
        self.sync_hex_inputs(&appearance, window, cx);
        cx.notify();
    }

    /// 切换颜色模式；跟随系统 / 浅色 / 深色都会带动前背景色跟随预设。
    fn set_mode(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if !appearance.apply_theme_mode(mode) {
            return;
        }
        apply_appearance(&self.app_state, appearance.clone(), Some(&mut *window), cx);
        self.sync_hex_inputs(&appearance, window, cx);
        self.background_error = None;
        self.foreground_error = None;
    }

    /// 切换主题预设：强调色跟着换，前/背景色重新跟随预设色板。
    fn set_preset(&mut self, preset_id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if !appearance.apply_preset(preset_id) {
            return;
        }
        apply_appearance(&self.app_state, appearance.clone(), Some(&mut *window), cx);
        self.sync_hex_inputs(&appearance, window, cx);
        self.background_error = None;
        self.foreground_error = None;
    }

    /// 切换强调色。
    fn set_accent(&mut self, hex: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        let hex = normalize_hex(hex).unwrap_or(appearance.accent_hex.clone());
        if appearance.accent_hex == hex {
            return;
        }
        appearance.accent_hex = hex;
        apply_appearance(&self.app_state, appearance, Some(&mut *window), cx);
    }

    /// 切换字体。
    fn set_font(&mut self, font_id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if appearance.font_family == font_id {
            return;
        }
        appearance.font_family = font_id.to_string();
        apply_appearance(&self.app_state, appearance, Some(&mut *window), cx);
    }

    /// 开关左侧栏半透明毛玻璃。
    fn set_vibrancy(&mut self, vibrancy: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if appearance.sidebar_vibrancy == vibrancy {
            return;
        }
        appearance.sidebar_vibrancy = vibrancy;
        apply_appearance(&self.app_state, appearance, Some(&mut *window), cx);
    }

    /// 开关「减弱动态效果」：即时生效，下一次切换就不再播放过渡。
    fn set_reduce_motion(&mut self, reduce: bool, cx: &mut Context<Self>) {
        self.app_state
            .update(cx, |state, cx| state.set_reduce_motion(reduce, cx));
    }

    /// Hex 输入变化：合法就立即生效，非法则保留上一合法值并提示。
    fn on_hex_changed(&mut self, slot: HexSlot, cx: &mut Context<Self>) {
        let input = match slot {
            HexSlot::Background => self.background_hex.clone(),
            HexSlot::Foreground => self.foreground_hex.clone(),
        };
        let raw = input.read(cx).value().to_string();

        let Some(hex) = normalize_hex(&raw) else {
            // 打字过程中的中间态（例如 `#FF`）不算错误，也不写配置。
            if is_typing_hex(&raw) {
                set_error(self, slot, None);
            } else {
                set_error(
                    self,
                    slot,
                    Some(SharedString::from(format!(
                        "{}不是合法的 6 位十六进制色值，已保留上一次的有效颜色（例如 #FFFFFF）",
                        slot.title()
                    ))),
                );
            }
            cx.notify();
            return;
        };

        let mut appearance = self.app_state.read(cx).appearance().clone();
        match slot {
            HexSlot::Background => {
                if appearance.background_hex.as_deref() == Some(hex.as_str()) {
                    set_error(self, slot, None);
                    cx.notify();
                    return;
                }
                appearance.background_hex = Some(hex);
            }
            HexSlot::Foreground => {
                if appearance.foreground_hex.as_deref() == Some(hex.as_str()) {
                    set_error(self, slot, None);
                    cx.notify();
                    return;
                }
                appearance.foreground_hex = Some(hex);
            }
        }
        set_error(self, slot, None);
        apply_appearance(&self.app_state, appearance, None, cx);
        cx.notify();
    }

    /// 侧栏透明度滑块。
    fn on_opacity_changed(&mut self, cx: &mut Context<Self>) {
        let value = match self.sidebar_opacity.read(cx).value() {
            SliderValue::Single(value) => value,
            SliderValue::Range(start, _) => start,
        };
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if (appearance.sidebar_opacity - value).abs() < f32::EPSILON {
            return;
        }
        appearance.sidebar_opacity = value;
        apply_appearance(&self.app_state, appearance, None, cx);
    }

    /// 把当前**生效**的前/背景色写回两个输入框（切换预设、模式、重置后调用）。
    ///
    /// 未自定义时展示的是预设色板按当前明暗解析出的值，保证输入框与界面一致。
    fn sync_hex_inputs(
        &self,
        appearance: &AppearanceSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dark = cx.theme().mode.is_dark();
        let background = appearance.background(dark).to_string();
        let foreground = appearance.foreground(dark).to_string();
        self.background_hex.update(cx, |input, cx| {
            input.set_value(background, window, cx);
        });
        self.foreground_hex.update(cx, |input, cx| {
            input.set_value(foreground, window, cx);
        });
    }

    /// 「重置为默认设置」：先弹确认弹窗，确认后恢复全部外观默认值。
    fn confirm_reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let page = page.clone();
            alert
                .confirm()
                .title("恢复默认外观？")
                .description(
                    "颜色模式、主题预设、强调色、背景色、前景色、字体与侧栏透明度都会恢复为默认值。",
                )
                .ok_text("恢复默认")
                .cancel_text("取消")
                .on_ok(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.reset_to_default(window, cx));
                    true
                })
        });
    }

    /// 恢复默认外观并同步所有控件。
    fn reset_to_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = AppearanceSettings::default();
        apply_appearance(&self.app_state, appearance.clone(), Some(&mut *window), cx);
        self.sync_hex_inputs(&appearance, window, cx);
        self.sidebar_opacity.update(cx, |slider, cx| {
            slider.set_value(appearance.sidebar_opacity, window, cx);
        });
        self.background_error = None;
        self.foreground_error = None;
        self.import_error = None;
        self.import_notice = Some(SharedString::from("已恢复默认外观设置"));
        cx.notify();
    }

    /// 把「导入主题 JSON」输入框里的内容应用为当前外观。
    fn apply_imported_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let json = self.import_json.read(cx).value().to_string();
        let mut appearance = self.app_state.read(cx).appearance().clone();
        let result =
            ThemeDocument::parse(&json).and_then(|document| document.apply_to(&mut appearance));
        match result {
            Ok(()) => {
                apply_appearance(&self.app_state, appearance.clone(), Some(&mut *window), cx);
                self.sync_hex_inputs(&appearance, window, cx);
                self.background_error = None;
                self.foreground_error = None;
                self.import_error = None;
                self.import_notice = Some(SharedString::from("已导入主题，外观已更新"));
            }
            Err(error) => {
                // 非法 JSON / 非法色值只提示，不动当前外观。
                self.import_error = Some(SharedString::from(format!("{error}")));
                self.import_notice = None;
            }
        }
        cx.notify();
    }

    /// 三张颜色模式预览卡。
    fn render_mode_cards(
        &self,
        appearance: &AppearanceSettings,
        preset: &'static ThemePreset,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .w_full()
            .gap(px(10.))
            .children(
                ThemeMode::ALL
                    .iter()
                    .map(|mode| self.render_mode_card(*mode, appearance.mode, preset, cx)),
            )
            .into_any_element()
    }

    /// 单张颜色模式预览卡。
    fn render_mode_card(
        &self,
        mode: ThemeMode,
        current: ThemeMode,
        preset: &'static ThemePreset,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let selected = mode == current;
        let border = if selected {
            theme.primary
        } else {
            theme.border
        };
        let card_bg = if selected {
            theme.accent
        } else {
            theme.background
        };
        let label_color = if selected {
            theme.primary
        } else {
            theme.muted_foreground
        };

        let preview = match mode {
            ThemeMode::System => h_flex()
                .w_full()
                .h(MODE_PREVIEW_HEIGHT)
                .overflow_hidden()
                .rounded(px(4.))
                .child(preview_panel(preview_palette(preset, false)))
                .child(preview_panel(preview_palette(preset, true))),
            ThemeMode::Light => div()
                .w_full()
                .h(MODE_PREVIEW_HEIGHT)
                .overflow_hidden()
                .rounded(px(4.))
                .child(preview_panel(preview_palette(preset, false))),
            ThemeMode::Dark => div()
                .w_full()
                .h(MODE_PREVIEW_HEIGHT)
                .overflow_hidden()
                .rounded(px(4.))
                .child(preview_panel(preview_palette(preset, true))),
        };

        let page = cx.entity().downgrade();

        v_flex()
            .id(crate::workspace::element_id("appearance-mode", mode.key()))
            .w(MODE_CARD_WIDTH)
            .gap(px(6.))
            .p(px(6.))
            .rounded(px(9.))
            .border_1()
            .border_color(border)
            .bg(card_bg)
            .cursor_pointer()
            .hover(|this| this.border_color(theme.primary))
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |page, cx| page.set_mode(mode, window, cx));
            })
            .child(preview)
            .child(div().text_xs().text_color(label_color).child(mode.title()))
            .into_any_element()
    }

    /// 主题预设行：导入 / 复制 + 内置预设下拉。
    fn render_preset_control(
        &self,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let preset = appearance.resolved_preset();
        let theme_json = ThemeDocument::to_json(appearance)
            .unwrap_or_else(|error| format!("主题 JSON 生成失败：{error}"));

        let import_button = {
            let page = cx.entity().downgrade();
            Button::new("appearance-import-theme")
                .outline()
                .small()
                .selected(self.import_open)
                .icon(Icon::new(AssetIcon::Upload).size_4())
                .tooltip("导入主题 JSON")
                .accessibility_label("导入主题 JSON")
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| {
                        page.import_open = !page.import_open;
                        page.import_error = None;
                        page.import_notice = None;
                        cx.notify();
                    });
                })
        };

        let copy_button = Clipboard::new("appearance-copy-theme")
            .value(theme_json)
            .small()
            .tooltip("复制当前主题 JSON")
            .accessibility_label("复制当前主题 JSON");

        let preset_menu = {
            let page = cx.entity().downgrade();
            Button::new("appearance-preset")
                .outline()
                .small()
                .label(preset.title)
                .icon(Icon::new(IconName::Palette).size_4())
                .dropdown_caret(true)
                .tooltip(preset.summary)
                .dropdown_menu(move |menu, _, _| {
                    THEME_PRESETS.iter().fold(menu, |menu, candidate| {
                        let page = page.clone();
                        let id = candidate.id;
                        menu.item(
                            PopupMenuItem::new(candidate.title)
                                .checked(candidate.id == preset.id)
                                .on_click(move |_, window, cx| {
                                    let _ =
                                        page.update(cx, |page, cx| page.set_preset(id, window, cx));
                                }),
                        )
                    })
                })
        };

        h_flex()
            .items_center()
            .gap(px(6.))
            .child(import_button)
            .child(copy_button)
            .child(preset_menu)
            .into_any_element()
    }

    /// 强调色胶囊下拉：左侧实心圆点色标 + 名称。
    fn render_accent_control(
        &self,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let current_hex = appearance.accent_hex.clone();
        let current_name = accent_name(&current_hex).unwrap_or("自定义");
        let dot_color = theme_bridge::parse_hex(&current_hex).unwrap_or(theme.primary);

        let page = cx.entity().downgrade();
        let fallback = theme.primary;
        // `PopupMenuItem` 不是 `Clone`，所以只在闭包里现造菜单项；这里先备好纯数据。
        let accent_items: Vec<(&'static str, &'static str, Hsla)> = ACCENT_PRESETS
            .iter()
            .map(|accent| {
                (
                    accent.hex,
                    accent.name,
                    theme_bridge::parse_hex(accent.hex).unwrap_or(fallback),
                )
            })
            .collect();
        let current = current_hex.clone();

        Button::new("appearance-accent")
            .outline()
            .small()
            .label(current_name)
            .icon(Icon::new(AssetIcon::Circle).size_3().text_color(dot_color))
            .dropdown_caret(true)
            .tooltip("强调色")
            .dropdown_menu(move |menu, _, _| {
                accent_items.iter().fold(menu, |menu, (hex, name, dot)| {
                    let hex = *hex;
                    let name = *name;
                    let dot = *dot;
                    let selected = hex == current.as_str();
                    let page = page.clone();
                    menu.item(
                        PopupMenuItem::element(move |_, _| {
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(div().size(px(10.)).rounded(px(5.)).bg(dot))
                                .child(div().text_sm().child(name))
                        })
                        .checked(selected)
                        .on_click(move |_, window, cx| {
                            let _ = page.update(cx, |page, cx| page.set_accent(hex, window, cx));
                        }),
                    )
                })
            })
            .into_any_element()
    }

    /// 背景色 / 前景色：色块 + Hex 输入。
    fn render_hex_control(
        &self,
        slot: HexSlot,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let dark = theme.mode.is_dark();
        let (input, value, error) = match slot {
            HexSlot::Background => (
                self.background_hex.clone(),
                appearance.background(dark).to_string(),
                self.background_error.clone(),
            ),
            HexSlot::Foreground => (
                self.foreground_hex.clone(),
                appearance.foreground(dark).to_string(),
                self.foreground_error.clone(),
            ),
        };
        let swatch = theme_bridge::parse_hex(&value).unwrap_or(theme.muted);

        v_flex()
            .items_end()
            .gap(px(4.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(2.))
                    .h(px(28.))
                    .pl(px(7.))
                    .pr(px(4.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        div()
                            .size(px(15.))
                            .flex_shrink_0()
                            .rounded(px(8.))
                            .bg(swatch)
                            .border_1()
                            .border_color(theme.border),
                    )
                    .child(Input::new(&input).appearance(false).small().w(px(88.))),
            )
            .when_some(error, |this, message| {
                this.child(hint_line(message, theme.danger))
            })
            .into_any_element()
    }

    /// 字体下拉。
    fn render_font_control(
        &self,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 未知字体名（用户手工改过配置文件）直接原样显示，不 panic。
        let current_label: SharedString = match font_label(&appearance.font_family) {
            Some(label) => label.into(),
            None => appearance.font_family.clone().into(),
        };
        let page = cx.entity().downgrade();
        let selected = current_label.clone();
        let trigger_label = current_label.clone();

        Button::new("appearance-font")
            .outline()
            .small()
            .label(trigger_label)
            .icon(Icon::new(AssetIcon::Type).size_4())
            .dropdown_caret(true)
            .tooltip("界面字体")
            .dropdown_menu(move |menu, _, _| {
                FONT_CHOICES.iter().fold(menu, |menu, choice| {
                    let page = page.clone();
                    let id = choice.id;
                    let checked = choice.label == selected.as_ref();
                    menu.item(PopupMenuItem::new(choice.label).checked(checked).on_click(
                        move |_, window, cx| {
                            let _ = page.update(cx, |page, cx| page.set_font(id, window, cx));
                        },
                    ))
                })
            })
            .into_any_element()
    }

    /// 「减弱动态效果」开关。
    fn render_reduce_motion_switch(
        &self,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let page = cx.entity().downgrade();
        Switch::new("appearance-reduce-motion")
            .checked(appearance.reduce_motion)
            .tooltip("开启后页面切换、侧边栏伸缩等过渡全部立即完成")
            .on_change(move |checked, _, cx| {
                let checked = *checked;
                let _ = page.update(cx, |page, cx| page.set_reduce_motion(checked, cx));
            })
            .into_any_element()
    }

    /// 「高级」折叠区开关。
    fn render_advanced_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let open = self.advanced_open;
        let page = cx.entity().downgrade();

        Button::new("appearance-advanced-toggle")
            .ghost()
            .small()
            .label("高级")
            .icon(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size_4(),
            )
            .tooltip(if open {
                "收起高级选项"
            } else {
                "展开高级选项（毛玻璃与侧栏透明度）"
            })
            .text_color(theme.muted_foreground)
            .on_click(move |_, _, cx| {
                let _ = page.update(cx, |page, cx| {
                    page.advanced_open = !page.advanced_open;
                    cx.notify();
                });
            })
            .into_any_element()
    }

    /// 「重置为默认设置」按钮。
    fn render_reset_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let page = cx.entity().downgrade();
        Button::new("appearance-reset")
            .outline()
            .small()
            .label("重置为默认设置")
            .icon(Icon::new(AssetIcon::RotateCcw).size_4())
            .tooltip("恢复全部外观默认值")
            .disabled(self.app_state.read(cx).appearance().is_default())
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |page, cx| page.confirm_reset(window, cx));
            })
            .into_any_element()
    }

    /// 高级区：毛玻璃开关 + 侧栏透明度滑块。
    fn render_advanced_group(
        &self,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let opacity = appearance.sidebar_opacity;

        let vibrancy_switch = {
            let page = cx.entity().downgrade();
            Switch::new("appearance-vibrancy")
                .checked(appearance.sidebar_vibrancy)
                .tooltip("关闭后窗口退回不透明材质，适合低配机或特殊系统版本")
                .on_change(move |checked, window, cx| {
                    let checked = *checked;
                    let _ = page.update(cx, |page, cx| page.set_vibrancy(checked, window, cx));
                })
        };

        let opacity_slider = h_flex()
            .w(px(240.))
            .items_center()
            .gap(px(10.))
            .child(Slider::new(&self.sidebar_opacity).flex_1())
            .child(
                div()
                    .w(px(40.))
                    .text_xs()
                    .text_color(muted)
                    .child(format!("{}%", (opacity * 100.).round() as i32)),
            );

        settings_group(
            "高级",
            Some("左侧栏半透明毛玻璃与透底程度，实时生效"),
            vec![
                setting_row(
                    "左侧栏半透明毛玻璃（Vibrancy）",
                    "关闭后侧栏使用纯色底，窗口不再透出桌面模糊",
                    vibrancy_switch.into_any_element(),
                    cx,
                ),
                setting_row(
                    "侧栏透明度",
                    "55% 更透、95% 更实；只影响左侧栏，右侧主卡片始终不透明",
                    opacity_slider.into_any_element(),
                    cx,
                ),
            ],
            cx,
        )
    }

    /// 导入主题 JSON 的内联面板。
    fn render_import_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let motion_enabled = !self.app_state.read(cx).reduce_motion();

        let apply_button = {
            let page = cx.entity().downgrade();
            Button::new("appearance-import-apply")
                .primary()
                .small()
                .label("应用主题")
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| page.apply_imported_theme(window, cx));
                })
        };

        let close_button = {
            let page = cx.entity().downgrade();
            Button::new("appearance-import-close")
                .ghost()
                .small()
                .label("收起")
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| {
                        page.import_open = false;
                        page.import_error = None;
                        cx.notify();
                    });
                })
        };

        v_flex()
            .w_full()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .child(div().text_sm().font_semibold().child("导入主题 JSON"))
            .child(
                div().text_xs().text_color(muted).child(
                    "把「复制当前主题 JSON」得到的内容粘贴进来，只接受语义颜色与 6 位 Hex 色值",
                ),
            )
            .child(Input::new(&self.import_json).small().cleanable(true))
            // 导入 / 导出的提示与错误：文案一变就换动画 id，因此「已导入主题」
            // 「已恢复默认外观设置」、JSON 解析失败都会轻柔浮现一次；无关重绘
            // （拖动滑块、切换开关）不会重播。
            .when_some(self.import_error.clone(), |this, message| {
                this.child(animated_fade(
                    transition_id("appearance-import-error", &message, 0),
                    motion_enabled,
                    hint_line(message, theme.danger),
                ))
            })
            .when_some(self.import_notice.clone(), |this, message| {
                this.child(animated_fade(
                    transition_id("appearance-import-notice", &message, 0),
                    motion_enabled,
                    hint_line(message, theme.success),
                ))
            })
            .child(
                h_flex()
                    .gap(px(6.))
                    .justify_end()
                    .child(close_button)
                    .child(apply_button),
            )
            .into_any_element()
    }
}

impl Render for AppearancePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let appearance = self.app_state.read(cx).appearance().clone();
        let preset = appearance.resolved_preset();

        v_flex()
            .id("appearance-page")
            .w_full()
            .gap(px(16.))
            .child(settings_group(
                "视觉风格",
                Some("颜色、主题、色值与字体，修改后立即生效"),
                vec![
                    setting_row_stacked(
                        "颜色模式",
                        "跟随系统时会随 macOS 的浅色 / 深色外观自动切换",
                        self.render_mode_cards(&appearance, preset, cx),
                        cx,
                    ),
                    setting_row(
                        "主题预设",
                        "内置色板，可导入或复制主题 JSON",
                        self.render_preset_control(&appearance, cx),
                        cx,
                    ),
                    setting_row(
                        "强调色",
                        "按钮、选中态与聚焦描边使用的主色",
                        self.render_accent_control(&appearance, cx),
                        cx,
                    ),
                    setting_row(
                        "背景色",
                        "右侧主卡片背景，始终不透明",
                        self.render_hex_control(HexSlot::Background, &appearance, cx),
                        cx,
                    ),
                    setting_row(
                        "前景色",
                        "主要文字颜色",
                        self.render_hex_control(HexSlot::Foreground, &appearance, cx),
                        cx,
                    ),
                    setting_row(
                        "字体",
                        "界面使用的系统字体，切换后立即生效",
                        self.render_font_control(&appearance, cx),
                        cx,
                    ),
                    setting_row(
                        "减弱动态效果",
                        "关闭页面切换与侧边栏伸缩的过渡动画，全部改为即时切换（无障碍 / 低功耗）",
                        self.render_reduce_motion_switch(&appearance, cx),
                        cx,
                    ),
                ],
                cx,
            ))
            .when(self.import_open, |this| {
                this.child(self.render_import_panel(cx))
            })
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(self.render_advanced_toggle(cx))
                    .child(self.render_reset_button(cx)),
            )
            .when(self.advanced_open, |this| {
                this.child(self.render_advanced_group(&appearance, cx))
            })
    }
}

/// 预览卡里的一块桌面缩略图（左侧栏 + 两行内容条）。
fn preview_panel(palette: PreviewPalette) -> AnyElement {
    h_flex()
        .flex_1()
        .h_full()
        .bg(palette.background)
        .child(div().w(PREVIEW_SIDEBAR_WIDTH).h_full().bg(palette.sidebar))
        .child(
            v_flex()
                .flex_1()
                .gap(px(3.))
                .p(px(5.))
                .child(preview_bar(palette.foreground.alpha(0.75), px(18.)))
                .child(preview_bar(palette.muted, px(26.)))
                .child(preview_bar(palette.foreground.alpha(0.35), px(14.))),
        )
        .into_any_element()
}

/// 缩略图里的一条“文字”。
fn preview_bar(color: Hsla, width: Pixels) -> AnyElement {
    div()
        .h(px(3.))
        .w(width)
        .rounded(px(2.))
        .bg(color)
        .into_any_element()
}

/// 记录 / 清除某个字段的校验提示。
fn set_error(page: &mut AppearancePage, slot: HexSlot, message: Option<SharedString>) {
    match slot {
        HexSlot::Background => page.background_error = message,
        HexSlot::Foreground => page.foreground_error = message,
    }
}

/// 输入过程中的合法中间态：全为十六进制字符且不足 6 位（含空串）。
///
/// 这样逐字输入 `#FFFFFF` 时不会每敲一个字符就报一次错。
fn is_typing_hex(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return true;
    }
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    digits.len() < 6 && digits.chars().all(|ch| ch.is_ascii_hexdigit())
}
