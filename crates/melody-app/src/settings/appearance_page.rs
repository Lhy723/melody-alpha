//! 「外观」设置页（图二同款）。
//!
//! 六项核心设置全部实时生效，并且都只通过 [`crate::settings::apply_appearance`]
//! 这一个收口写盘 + 刷新 `cx.theme()`：
//!
//! 1. 颜色模式：三张微型桌面预览卡（跟随系统 / 浅色 / 深色）；
//! 2. 主题预设：导入 / 复制主题 JSON + 内置预设下拉；
//! 3. 强调色：带色标的胶囊下拉；
//! 4. 背景色 / 前景色：带色块的 Hex 输入，非法输入保留上一合法值并给出中文提示；
//! 5. 文字：界面 / 回复 / 代码 / 终端四行，每行字体下拉 + 字号步进器，附实时预览；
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
    WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use melody_core::appearance::{
    TypographySettings, CODE_SIZE_MAX, CODE_SIZE_MIN, PROSE_SIZE_MAX, PROSE_SIZE_MIN,
    TERMINAL_SIZE_MAX, TERMINAL_SIZE_MIN, UI_SIZE_MAX, UI_SIZE_MIN,
};
use melody_core::{
    accent_name, font_label, normalize_hex, AppearanceSettings, ThemeDocument, ThemeMode,
    ThemePreset, ACCENT_PRESETS, FONT_CHOICES, SIDEBAR_OPACITY_MAX, SIDEBAR_OPACITY_MIN,
    SYSTEM_FONT_ID, THEME_PRESETS,
};

use crate::app_state::AppState;
use crate::motion::{animated_fade, transition_id};
use crate::settings::{
    apply_appearance, hint_line, setting_row, setting_row_stacked, settings_group,
    SETTINGS_CAPTION_FONT_SIZE, SETTINGS_CAPTION_LINE_HEIGHT, SETTINGS_HINT_FONT_SIZE,
    SETTINGS_HINT_LINE_HEIGHT, SETTINGS_PAGE_GAP, SETTINGS_ROW_FONT_SIZE, SETTINGS_ROW_LINE_HEIGHT,
};
use crate::theme_bridge::{self, preview_palette, PreviewPalette, WEIGHT_MEDIUM, WEIGHT_SEMIBOLD};
use crate::tray;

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

/// 排版设置的四类文字角色（对应 Kettu Settings › Appearance › Text 的四行）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypographyRole {
    /// 界面。
    Ui,
    /// 回复正文。
    Prose,
    /// 代码。
    Code,
    /// 终端。
    Terminal,
}

impl TypographyRole {
    /// 四行固定顺序：界面 / 回复 / 代码 / 终端。
    const ALL: [Self; 4] = [Self::Ui, Self::Prose, Self::Code, Self::Terminal];

    /// 稳定 id 片段。
    fn key(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::Prose => "prose",
            Self::Code => "code",
            Self::Terminal => "terminal",
        }
    }

    /// 行标题。
    fn title(self) -> &'static str {
        match self {
            Self::Ui => "界面",
            Self::Prose => "回复",
            Self::Code => "代码",
            Self::Terminal => "终端",
        }
    }

    /// 行说明。
    fn description(self) -> &'static str {
        match self {
            Self::Ui => "侧栏、菜单、设置与按钮等界面文字",
            Self::Prose => "对话回复正文与输入框文字",
            Self::Code => "代码块、差异与工具输出",
            Self::Terminal => "工作台与插件终端",
        }
    }

    /// 字体下拉的提示文案。
    fn font_tooltip(self) -> &'static str {
        match self {
            Self::Ui => "界面字体",
            Self::Prose => "回复字体",
            Self::Code => "代码字体",
            Self::Terminal => "终端字体",
        }
    }

    /// 读取该角色自己的字体字段（空串表示继承）。
    fn font(self, typography: &TypographySettings) -> &str {
        match self {
            Self::Ui => &typography.ui_font_family,
            Self::Prose => &typography.prose_font_family,
            Self::Code => &typography.code_font_family,
            Self::Terminal => &typography.terminal_font_family,
        }
    }

    /// 写入该角色的字体字段。
    fn set_font(self, typography: &mut TypographySettings, id: &str) {
        let target = match self {
            Self::Ui => &mut typography.ui_font_family,
            Self::Prose => &mut typography.prose_font_family,
            Self::Code => &mut typography.code_font_family,
            Self::Terminal => &mut typography.terminal_font_family,
        };
        *target = id.to_string();
    }

    /// 读取该角色的字号。
    fn size(self, typography: &TypographySettings) -> f32 {
        match self {
            Self::Ui => typography.ui_size,
            Self::Prose => typography.prose_size,
            Self::Code => typography.code_size,
            Self::Terminal => typography.terminal_size,
        }
    }

    /// 写入该角色的字号。
    fn set_size(self, typography: &mut TypographySettings, size: f32) {
        match self {
            Self::Ui => typography.ui_size = size,
            Self::Prose => typography.prose_size = size,
            Self::Code => typography.code_size = size,
            Self::Terminal => typography.terminal_size = size,
        }
    }

    /// 字号合法区间。
    fn size_range(self) -> (f32, f32) {
        match self {
            Self::Ui => (UI_SIZE_MIN, UI_SIZE_MAX),
            Self::Prose => (PROSE_SIZE_MIN, PROSE_SIZE_MAX),
            Self::Code => (CODE_SIZE_MIN, CODE_SIZE_MAX),
            Self::Terminal => (TERMINAL_SIZE_MIN, TERMINAL_SIZE_MAX),
        }
    }

    /// 当前实际生效的字体标识（用于下拉选中态与显示名称）。
    fn effective_font_id(self, appearance: &AppearanceSettings) -> String {
        let typography = &appearance.typography;
        let own = self.font(typography);
        if !own.is_empty() {
            return own.to_string();
        }
        match self {
            Self::Ui => appearance.font_family.clone(),
            Self::Prose => {
                if typography.ui_font_family.is_empty() {
                    appearance.font_family.clone()
                } else {
                    typography.ui_font_family.clone()
                }
            }
            Self::Code => SYSTEM_FONT_ID.to_string(),
            Self::Terminal => {
                if typography.code_font_family.is_empty() {
                    SYSTEM_FONT_ID.to_string()
                } else {
                    typography.code_font_family.clone()
                }
            }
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

    /// 切换某个文字角色的字体。
    fn set_typography_font(
        &mut self,
        role: TypographyRole,
        font_id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        if role.font(&appearance.typography) == font_id {
            return;
        }
        role.set_font(&mut appearance.typography, font_id);
        apply_appearance(&self.app_state, appearance, Some(&mut *window), cx);
        cx.notify();
    }

    /// 步进某个文字角色的字号（每次 ±1px，钳制在合法区间内）。
    fn step_typography_size(
        &mut self,
        role: TypographyRole,
        delta: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut appearance = self.app_state.read(cx).appearance().clone();
        let (min, max) = role.size_range();
        let current = role.size(&appearance.typography);
        let next = (current + delta).clamp(min, max);
        if (next - current).abs() < f32::EPSILON {
            return;
        }
        role.set_size(&mut appearance.typography, next);
        apply_appearance(&self.app_state, appearance, Some(&mut *window), cx);
        cx.notify();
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
                    "颜色模式、主题预设、强调色、背景色、前景色、字体与字号、侧栏透明度都会恢复为默认值。",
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
        let is_dark = theme.mode.is_dark();
        let selected = mode == current;
        let card_bg = crate::settings::settings_card_bg(cx);
        let border = if selected {
            theme.primary
        } else {
            theme.border.alpha(if is_dark { 0.55 } else { 0.62 })
        };
        let label_color = if selected {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let mut shadow = crate::settings::settings_card_shadow(is_dark);
        if selected {
            shadow.insert(
                0,
                gpui_kit::component::box_shadow(0., 0., 0., 2., theme.primary),
            );
        }

        let preview = match mode {
            ThemeMode::System => h_flex()
                .w_full()
                .h(MODE_PREVIEW_HEIGHT)
                .overflow_hidden()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border.alpha(0.45))
                .child(preview_panel(preview_palette(preset, false)))
                .child(preview_panel(preview_palette(preset, true))),
            ThemeMode::Light => div()
                .w_full()
                .h(MODE_PREVIEW_HEIGHT)
                .overflow_hidden()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border.alpha(0.45))
                .child(preview_panel(preview_palette(preset, false))),
            ThemeMode::Dark => div()
                .w_full()
                .h(MODE_PREVIEW_HEIGHT)
                .overflow_hidden()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border.alpha(0.45))
                .child(preview_panel(preview_palette(preset, true))),
        };

        let page = cx.entity().downgrade();

        v_flex()
            .id(crate::ui::element_id("appearance-mode", mode.key()))
            .w(MODE_CARD_WIDTH)
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(border)
            .bg(card_bg)
            .shadow(shadow)
            .cursor_pointer()
            .hover({
                let hover_border = theme.border.alpha(0.95);
                move |this| {
                    this.border_color(hover_border).shadow(vec![
                        gpui_kit::component::box_shadow(0., 2., 6., 0., black().opacity(0.08)),
                        gpui_kit::component::box_shadow(0., 1., 2., 0., black().opacity(0.05)),
                    ])
                }
            })
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |page, cx| page.set_mode(mode, window, cx));
            })
            .child(preview)
            .child(
                div()
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(label_color)
                    .child(mode.title()),
            )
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
                                .child(
                                    div()
                                        .text_size(px(SETTINGS_ROW_FONT_SIZE))
                                        .line_height(px(18.))
                                        .child(name),
                                )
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

    /// 某个文字角色的字体下拉。
    fn render_typography_font_control(
        &self,
        role: TypographyRole,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current_id = role.effective_font_id(appearance);
        // 未知字体名（用户手工改过配置文件）直接原样显示，不 panic。
        let current_label: SharedString = match font_label(&current_id) {
            Some(label) => label.into(),
            None => current_id.clone().into(),
        };
        let page = cx.entity().downgrade();
        let selected = current_id;
        let trigger_label = current_label;

        Button::new(ElementId::Name(SharedString::from(format!(
            "appearance-typography-font-{}",
            role.key()
        ))))
        .outline()
        .small()
        .label(trigger_label)
        .icon(Icon::new(AssetIcon::Type).size_4())
        .dropdown_caret(true)
        .tooltip(role.font_tooltip())
        .dropdown_menu(move |menu, _, _| {
            FONT_CHOICES.iter().fold(menu, |menu, choice| {
                let page = page.clone();
                let id = choice.id;
                let checked = choice.id == selected.as_str();
                menu.item(PopupMenuItem::new(choice.label).checked(checked).on_click(
                    move |_, window, cx| {
                        let _ = page.update(cx, |page, cx| {
                            page.set_typography_font(role, id, window, cx)
                        });
                    },
                ))
            })
        })
        .into_any_element()
    }

    /// 某个文字角色的字号步进器：`- 13 +`。
    fn render_typography_size_control(
        &self,
        role: TypographyRole,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (min, max) = role.size_range();
        let size = role.size(&appearance.typography);

        let decrease = {
            let page = cx.entity().downgrade();
            Button::new(ElementId::Name(SharedString::from(format!(
                "appearance-typography-{}-dec",
                role.key()
            ))))
            .ghost()
            .small()
            .icon(Icon::new(IconName::Minus).size_3())
            .tooltip("减小字号")
            .disabled(size <= min)
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |page, cx| {
                    page.step_typography_size(role, -1.0, window, cx)
                });
            })
        };
        let increase = {
            let page = cx.entity().downgrade();
            Button::new(ElementId::Name(SharedString::from(format!(
                "appearance-typography-{}-inc",
                role.key()
            ))))
            .ghost()
            .small()
            .icon(Icon::new(IconName::Plus).size_3())
            .tooltip("增大字号")
            .disabled(size >= max)
            .on_click(move |_, window, cx| {
                let _ = page.update(cx, |page, cx| {
                    page.step_typography_size(role, 1.0, window, cx)
                });
            })
        };

        h_flex()
            .items_center()
            .gap(px(2.))
            .h(px(28.))
            .px(px(2.))
            .rounded(px(14.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(decrease)
            .child(
                div()
                    .w(px(30.))
                    .text_center()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(theme.foreground)
                    .child(format_font_size(size)),
            )
            .child(increase)
            .into_any_element()
    }

    /// 一行文字设置：角色标题 + 说明 + 字体下拉 + 字号步进器。
    fn render_typography_row(
        &self,
        role: TypographyRole,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let control = h_flex()
            .items_center()
            .gap(px(8.))
            .child(self.render_typography_font_control(role, appearance, cx))
            .child(self.render_typography_size_control(role, appearance, cx))
            .into_any_element();
        setting_row(role.title(), role.description(), control, cx)
    }

    /// 四行文字设置的实时预览。
    fn render_typography_preview(
        &self,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let typography = theme_bridge::typography(appearance);
        let preview_line =
            |role: TypographyRole, sample: &'static str, font: SharedString, size: f32| {
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(32.))
                            .flex_shrink_0()
                            .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                            .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                            .text_color(theme.muted_foreground)
                            .child(role.title()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(font)
                            .text_size(px(size))
                            .text_color(theme.foreground)
                            .child(sample),
                    )
            };

        v_flex()
            .w_full()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .text_size(px(SETTINGS_CAPTION_FONT_SIZE))
                    .line_height(px(SETTINGS_CAPTION_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_MEDIUM))
                    .text_color(theme.muted_foreground)
                    .child("预览"),
            )
            .child(preview_line(
                TypographyRole::Ui,
                "界面文字 · 设置与侧栏",
                typography.ui_font_family.clone(),
                typography.ui_size,
            ))
            .child(preview_line(
                TypographyRole::Prose,
                "回复正文 · 这是一段示例文本",
                typography.prose_font_family.clone(),
                typography.prose_size,
            ))
            .child(preview_line(
                TypographyRole::Code,
                "fn main() { println!(\"hello\"); }",
                typography.code_font_family.clone(),
                typography.code_size,
            ))
            .child(preview_line(
                TypographyRole::Terminal,
                "~/code/melody main $ cargo test",
                typography.terminal_font_family.clone(),
                typography.terminal_size,
            ))
            .into_any_element()
    }

    /// 「文字」分组：界面 / 回复 / 代码 / 终端四行 + 实时预览。
    fn render_text_group(
        &self,
        appearance: &AppearanceSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows: Vec<AnyElement> = TypographyRole::ALL
            .iter()
            .map(|role| self.render_typography_row(*role, appearance, cx))
            .collect();
        rows.push(self.render_typography_preview(appearance, cx));
        settings_group(
            "文字",
            Some("界面、回复、代码与终端的字体与字号，修改后立即生效"),
            rows,
            cx,
        )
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
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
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
        let motion_enabled = crate::motion::motion_enabled(cx);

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
            .child(
                div()
                    .text_size(px(SETTINGS_ROW_FONT_SIZE))
                    .line_height(px(SETTINGS_ROW_LINE_HEIGHT))
                    .font_weight(FontWeight(WEIGHT_SEMIBOLD))
                    .child("导入主题 JSON"),
            )
            .child(
                div()
                    .text_size(px(SETTINGS_HINT_FONT_SIZE))
                    .line_height(px(SETTINGS_HINT_LINE_HEIGHT))
                    .text_color(muted)
                    .child(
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

        let tray_enabled = self.app_state.read(cx).tray_enabled();
        let tray_switch = {
            let app_state = self.app_state.clone();
            Switch::new("appearance-tray-enabled")
                .checked(tray_enabled)
                .tooltip("关闭后菜单栏不再显示托盘图标，主窗口关闭即退出应用")
                .on_change(move |checked, _, cx| {
                    let enabled = *checked;
                    app_state.update(cx, |state, cx| state.set_tray_enabled(enabled, cx));
                    tray::set_tray_visible(enabled, cx);
                })
        };
        let tray_group_title = if cfg!(target_os = "macos") {
            "菜单栏图标"
        } else if cfg!(target_os = "windows") {
            "通知区域图标"
        } else {
            "系统托盘图标"
        };
        let tray_row_desc = if cfg!(target_os = "macos") {
            "在 macOS 菜单栏常驻模板图标，关闭后点击红点将直接退出应用"
        } else if cfg!(target_os = "windows") {
            "在任务栏通知区域常驻应用图标"
        } else {
            "在系统托盘常驻应用图标"
        };

        v_flex()
            .id("appearance-page")
            .w_full()
            .gap(SETTINGS_PAGE_GAP)
            .child(settings_group(
                "视觉风格",
                Some("颜色、主题与色值，修改后立即生效"),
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
                ],
                cx,
            ))
            .child(settings_group(
                "动态效果",
                Some("控制过渡动画与界面微交互"),
                vec![setting_row(
                    "减弱动态效果",
                    if self.app_state.read(cx).system_reduce_motion() {
                        "系统已开启「减弱动态效果」，当前已自动生效；此开关仅保存应用内独立偏好"
                    } else {
                        "关闭页面切换与侧边栏伸缩的过渡动画，全部改为即时切换（自动跟随系统设置）"
                    },
                    self.render_reduce_motion_switch(&appearance, cx),
                    cx,
                )],
                cx,
            ))
            .child(self.render_text_group(&appearance, cx))
            .child(settings_group(
                tray_group_title,
                Some("控制应用常驻入口的显隐"),
                vec![setting_row(
                    "显示系统托盘图标",
                    tray_row_desc,
                    tray_switch.into_any_element(),
                    cx,
                )],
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

/// 字号展示：整数直接显示，带小数的旧配置保留一位小数。
fn format_font_size(size: f32) -> String {
    if (size - size.round()).abs() < 0.05 {
        format!("{}", size.round() as i32)
    } else {
        format!("{size:.1}")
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
