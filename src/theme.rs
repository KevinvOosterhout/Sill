use eframe::egui::{self, Color32, FontId, RichText, Stroke, TextStyle};

use std::sync::Arc;

pub mod dialog;
mod presets;
pub(crate) mod search_controls;
pub mod settings;
mod vira;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EditorPalette {
    pub background: Color32,
    pub gutter: Color32,
    pub active_line: Color32,
    pub selection: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub border: Color32,
    pub comment: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub number: Color32,
    pub function: Color32,
    pub type_name: Color32,
    pub error: Color32,
    pub warning: Color32,
    pub success: Color32,
}

impl Default for EditorPalette {
    fn default() -> Self {
        SILL_EDITOR_PALETTE
    }
}

pub(crate) const SILL_EDITOR_PALETTE: EditorPalette = EditorPalette {
    background: CANVAS,
    gutter: CANVAS,
    active_line: rgb(0x26282E),
    selection: ACTIVE,
    text: TEXT,
    muted: MUTED,
    accent: ACCENT,
    border: LINE,
    comment: COMMENT,
    keyword: rgb(0xCF8E6D),
    string: STRING,
    number: CONSTANT,
    function: rgb(0x56A8F5),
    type_name: rgb(0xBCBEC4),
    error: ERROR,
    warning: AMBER,
    success: SUCCESS,
};

const fn rgb(value: u32) -> Color32 {
    let [_, red, green, blue] = value.to_be_bytes();
    Color32::from_rgb(red, green, blue)
}

pub const CONTROL_HEIGHT: f32 = 28.0;
pub const COMPACT_CONTROL_HEIGHT: f32 = 24.0;
pub const ACTION_MIN_WIDTH: f32 = 80.0;
pub const CONTROL_GAP: f32 = 8.0;
pub const PANEL_INSET: i8 = 10;
pub const TOOLBAR_HEIGHT: f32 = 48.0;
pub const PANEL_GAP: i8 = 4;
pub const PANEL_RADIUS: u8 = 6;
pub const INPUT_MARGIN: egui::Margin = egui::Margin::symmetric(8, 4);

pub const CANVAS: Color32 = rgb(0x1E1F22);
pub const PANEL: Color32 = rgb(0x17181B);
pub const HEADER: Color32 = rgb(0x141517);
pub const TOOL_RAIL: Color32 = rgb(0x141517);
pub const INSET: Color32 = rgb(0x111215);
const SURFACE: Color32 = rgb(0x25272B);
pub const LINE: Color32 = rgb(0x292B2F);
pub const HOVER: Color32 = rgb(0x292B30);
pub const ACTIVE: Color32 = rgb(0x263D60);
pub const TEXT: Color32 = rgb(0xDFE1E5);
pub const MUTED: Color32 = rgb(0xA7ACB6);
pub const ACCENT: Color32 = rgb(0x70A5FF);
pub const SUCCESS: Color32 = rgb(0x68C584);
pub const AMBER: Color32 = rgb(0xE4A163);
pub const ERROR: Color32 = rgb(0xF36C72);
pub const COMMENT: Color32 = rgb(0x858991);
pub const STRING: Color32 = rgb(0x6AAB73);
pub const CONSTANT: Color32 = rgb(0x2AACB8);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct UiPalette {
    pub canvas: Color32,
    pub panel: Color32,
    pub header: Color32,
    pub tool_rail: Color32,
    pub inset: Color32,
    surface: Color32,
    pub line: Color32,
    pub hover: Color32,
    pub active: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
    pub comment: Color32,
    pub string: Color32,
    pub number: Color32,
    pub function: Color32,
    pub type_name: Color32,
    pub keyword: Color32,
}

const SILL_UI_PALETTE: UiPalette = UiPalette {
    canvas: CANVAS,
    panel: PANEL,
    header: HEADER,
    tool_rail: TOOL_RAIL,
    inset: INSET,
    surface: SURFACE,
    line: LINE,
    hover: HOVER,
    active: ACTIVE,
    text: TEXT,
    muted: MUTED,
    accent: ACCENT,
    success: SUCCESS,
    warning: AMBER,
    error: ERROR,
    comment: COMMENT,
    string: STRING,
    number: CONSTANT,
    function: SILL_EDITOR_PALETTE.function,
    type_name: SILL_EDITOR_PALETTE.type_name,
    keyword: SILL_EDITOR_PALETTE.keyword,
};

impl Default for UiPalette {
    fn default() -> Self {
        SILL_UI_PALETTE
    }
}

impl UiPalette {
    pub fn from_editor(editor: EditorPalette, high_contrast: bool) -> Self {
        let dark = editor.background.intensity() < 0.5;
        let surfaces = if editor.background == editor.gutter
            && (editor.background == CANVAS || editor.background == rgb(0x191A1C))
        {
            Self {
                canvas: editor.background,
                ..SILL_UI_PALETTE
            }
        } else {
            let outer = if dark { Color32::BLACK } else { Color32::WHITE };
            let panel = editor.gutter.lerp_to_gamma(editor.active_line, 0.55);
            Self {
                canvas: editor.background,
                panel,
                header: panel.lerp_to_gamma(editor.text, 0.045),
                tool_rail: editor.gutter,
                inset: editor.background.lerp_to_gamma(outer, 0.10),
                surface: panel.lerp_to_gamma(editor.text, 0.08),
                hover: panel.lerp_to_gamma(editor.text, 0.14),
                ..SILL_UI_PALETTE
            }
        };
        let text = if high_contrast {
            if dark { Color32::WHITE } else { Color32::BLACK }
        } else {
            editor.text
        };
        Self {
            line: if high_contrast {
                editor.muted
            } else {
                editor.border
            },
            active: editor.selection,
            text,
            muted: if high_contrast { text } else { editor.muted },
            accent: editor.accent,
            success: editor.success,
            warning: editor.warning,
            error: editor.error,
            comment: editor.comment,
            string: editor.string,
            number: editor.number,
            function: editor.function,
            type_name: editor.type_name,
            keyword: editor.keyword,
            ..surfaces
        }
    }

    fn visuals(self) -> egui::Visuals {
        let mut visuals = if self.canvas.intensity() < 0.5 {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        visuals.panel_fill = self.canvas;
        visuals.window_fill = self.panel;
        visuals.extreme_bg_color = self.inset;
        visuals.text_edit_bg_color = Some(self.inset);
        visuals.faint_bg_color = self.tool_rail;
        visuals.code_bg_color = self.header;
        visuals.weak_text_color = Some(self.muted);
        visuals.hyperlink_color = self.accent;
        visuals.warn_fg_color = self.warning;
        visuals.error_fg_color = self.error;
        visuals.window_corner_radius = PANEL_RADIUS.into();
        visuals.menu_corner_radius = PANEL_RADIUS.into();
        let shadow = egui::epaint::Shadow {
            offset: [0, 5],
            blur: 16,
            spread: 0,
            color: Color32::from_black_alpha(if visuals.dark_mode { 86 } else { 36 }),
        };
        visuals.window_shadow = shadow;
        visuals.popup_shadow = egui::epaint::Shadow {
            offset: [0, 3],
            blur: 10,
            ..shadow
        };
        visuals.window_stroke = Stroke::new(1.0_f32, self.line);
        visuals.selection.bg_fill = self.active;
        visuals.selection.stroke.color = self.text;
        visuals.text_cursor.stroke = Stroke::new(1.5_f32, self.text);
        let noninteractive = &mut visuals.widgets.noninteractive;
        noninteractive.bg_fill = self.panel;
        noninteractive.weak_bg_fill = self.panel;
        noninteractive.bg_stroke.color = self.line;
        noninteractive.fg_stroke.color = self.text;
        for (widget, fill, border) in [
            (&mut visuals.widgets.inactive, self.surface, self.line),
            (&mut visuals.widgets.hovered, self.hover, self.comment),
            (&mut visuals.widgets.active, self.active, self.accent),
            (&mut visuals.widgets.open, self.header, self.line),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0_f32, border);
            widget.fg_stroke.color = self.text;
            widget.corner_radius = 4.into();
            widget.expansion = 0.0;
        }
        visuals
    }
}

fn colors_id() -> egui::Id {
    egui::Id::new("workspace-ui-colors")
}

pub(crate) fn colors(ctx: &egui::Context) -> UiPalette {
    ctx.data(|data| data.get_temp(colors_id()))
        .unwrap_or(SILL_UI_PALETTE)
}

#[derive(Default)]
pub(crate) struct WorkspaceStyle {
    cached: Option<ResolvedStyle>,
}

struct ResolvedStyle {
    source: (settings::Scheme, bool),
    base: Arc<egui::Style>,
    colors: UiPalette,
    style: Arc<egui::Style>,
}

impl WorkspaceStyle {
    pub fn resolve(
        &mut self,
        ctx: &egui::Context,
        palette: settings::Scheme,
        high_contrast: bool,
    ) -> (UiPalette, Arc<egui::Style>) {
        let base = ctx.style();
        if let Some(cached) = &self.cached
            && cached.source == (palette, high_contrast)
            && Arc::ptr_eq(&base, &cached.base)
        {
            return (cached.colors, cached.style.clone());
        }
        let colors = palette.ui_colors(high_contrast);
        let visuals = colors.visuals();
        if self
            .cached
            .as_ref()
            .is_none_or(|cached| cached.style.visuals.dark_mode != visuals.dark_mode)
        {
            let native_theme = if visuals.dark_mode {
                egui::SystemTheme::Dark
            } else {
                egui::SystemTheme::Light
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(native_theme));
        }
        let style = Arc::new(egui::Style {
            visuals,
            ..(*base).clone()
        });
        self.cached = Some(ResolvedStyle {
            source: (palette, high_contrast),
            base,
            colors,
            style: style.clone(),
        });
        (colors, style)
    }
}

pub(crate) fn with_workspace_style<R>(
    ctx: &egui::Context,
    colors: UiPalette,
    style: Arc<egui::Style>,
    render: impl FnOnce() -> R,
) -> R {
    // Immediate viewports share egui's context with the launcher and other projects.
    let original = ctx.style();
    let previous = ctx.data_mut(|data| {
        let previous = data.get_temp::<UiPalette>(colors_id());
        data.insert_temp(colors_id(), colors);
        previous
    });
    ctx.set_style(style);
    let result = render();
    ctx.set_style(original);
    ctx.data_mut(|data| {
        if let Some(previous) = previous {
            data.insert_temp(colors_id(), previous);
        } else {
            data.remove::<UiPalette>(colors_id());
        }
    });
    result
}

pub fn apply_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    apply_fonts(ctx);
    ctx.style_mut(|style| {
        style.visuals = SILL_UI_PALETTE.visuals();
        style.animation_time = 0.12;
        style.text_styles.extend([
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Heading, FontId::proportional(23.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]);
        style.spacing.item_spacing = egui::vec2(CONTROL_GAP, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.spacing.interact_size.y = CONTROL_HEIGHT;
        style.spacing.menu_margin = egui::Margin::same(8);
        style.spacing.window_margin = egui::Margin::same(20);
        style.spacing.scroll.foreground_color = true;
        style.spacing.scroll.dormant_handle_opacity = 0.24;
    });
}

pub fn action_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(label).min_size(egui::vec2(ACTION_MIN_WIDTH, CONTROL_HEIGHT))
}

pub fn primary_action(ui: &mut egui::Ui, enabled: bool, label: &str) -> egui::Response {
    primary_action_widget(ui, enabled, action_button(label))
}

pub(crate) fn primary_action_widget(
    ui: &mut egui::Ui,
    enabled: bool,
    button: impl egui::Widget,
) -> egui::Response {
    ui.scope(|ui| {
        let colors = colors(ui.ctx());
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.weak_bg_fill = colors.active;
        widgets.inactive.bg_stroke.color = colors.comment;
        widgets.hovered.weak_bg_fill = colors.active;
        widgets.hovered.bg_stroke.color = colors.accent;
        ui.add_enabled(enabled, button)
    })
    .inner
}

pub fn text_field(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .margin(INPUT_MARGIN)
        .min_size(egui::vec2(0.0, CONTROL_HEIGHT))
        .vertical_align(egui::Align::Center)
}

pub fn text_area(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::multiline(text).margin(INPUT_MARGIN)
}

pub fn quiet_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(label).frame_when_inactive(false)
}

fn menu_style(style: &mut egui::Style) {
    // Keep egui's borderless menu visuals, but use the current interface density
    // for the clickable rows, including those in nested menus.
    let padding = style.spacing.button_padding;
    egui::containers::menu::menu_style(style);
    style.spacing.button_padding = padding;
    style.spacing.icon_spacing = style.spacing.item_spacing.x;
    style.spacing.item_spacing.y = 2.0;
}

pub(crate) fn menu(button: &egui::Response) -> egui::Popup<'static> {
    egui::Popup::menu(button).style(menu_style).gap(4.0)
}

pub(crate) fn context_menu(response: &egui::Response) -> egui::Popup<'static> {
    egui::Popup::context_menu(response).style(menu_style)
}

pub(crate) fn menu_button<'a>(
    ui: &mut egui::Ui,
    label: impl egui::IntoAtoms<'a>,
    contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    if egui::containers::menu::is_in_menu(ui) {
        return ui.menu_button(label, contents).response;
    }
    let button = ui.button(label);
    menu(&button).show(contents);
    button
}

pub(crate) const TAB_MARGIN: egui::Margin = egui::Margin::symmetric(4, 1);

/// One painted surface, with separate keyboard and pointer actions for select and close.
pub(crate) fn tab(
    ui: &mut egui::Ui,
    selected: Option<Color32>,
    hover: Color32,
    muted: Color32,
    unsaved: Option<Color32>,
    label: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::InnerResponse<(egui::Response, egui::Response)> {
    let mut frame = egui::Frame::new()
        .corner_radius(5)
        .inner_margin(TAB_MARGIN)
        .begin(ui);
    let (label, close) = frame
        .content_ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let label = label(ui);
            let close = ui.add_sized(
                [COMPACT_CONTROL_HEIGHT; 2],
                egui::Button::new("").frame(false),
            );
            (label, close)
        })
        .inner;
    let response = frame.allocate_space(ui);
    let hovered = ui.rect_contains_pointer(response.rect) && ui.is_enabled();
    frame.frame.fill = match (selected, hovered) {
        (Some(fill), true) => fill.lerp_to_gamma(ui.visuals().text_color(), 0.06),
        (Some(fill), false) => fill,
        (None, true) => hover,
        (None, false) => Color32::TRANSPARENT,
    };
    if label.has_focus() || close.has_focus() {
        frame.frame.stroke = Stroke::new(1.0_f32, ui.visuals().hyperlink_color);
    }
    frame.paint(ui);
    if selected.is_some() {
        ui.painter().hline(
            response.rect.x_range().shrink(3.0),
            response.rect.bottom() - 1.0,
            Stroke::new(2.0_f32, ui.visuals().hyperlink_color),
        );
    }
    let hint = if let Some(color) = unsaved {
        ui.painter().circle_filled(close.rect.center(), 3.0, color);
        "Close tab with unsaved changes"
    } else {
        if selected.is_some() || hovered || label.has_focus() || close.has_focus() {
            ui.painter().text(
                close.rect.center(),
                egui::Align2::CENTER_CENTER,
                "×",
                TextStyle::Button.resolve(ui.style()),
                muted,
            );
        }
        "Close tab"
    };
    close
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, close.enabled(), hint));
    egui::InnerResponse::new((label, close.on_hover_text(hint)), response)
}

pub fn tool_window_frame(ctx: &egui::Context) -> egui::Frame {
    let colors = colors(ctx);
    egui::Frame::new()
        .fill(colors.panel)
        .inner_margin(egui::Margin::symmetric(PANEL_INSET, 6))
        .stroke(Stroke::new(1.0_f32, colors.line))
}

pub fn toolbar_frame(ctx: &egui::Context) -> egui::Frame {
    tool_window_frame(ctx)
        .fill(colors(ctx).header)
        .inner_margin(egui::Margin::symmetric(PANEL_INSET, 6))
}

pub fn tool_window_header(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(CONTROL_HEIGHT);
        content(ui);
    });
    ui.separator();
}

pub(crate) fn tool_notice(ui: &mut egui::Ui, message: &str, busy: bool) -> egui::Response {
    ui.horizontal(|ui| {
        if busy {
            ui.add(egui::Spinner::new().size(13.0));
        }
        ui.add(
            egui::Label::new(RichText::new(message).color(ui.visuals().weak_text_color()))
                .wrap()
                .selectable(false),
        );
    })
    .response
}

pub fn tool_window_title(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(13.0).strong());
}

fn apply_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    #[cfg(target_os = "macos")]
    for (name, filename, family) in [
        ("System", "SFNS.ttf", egui::FontFamily::Proportional),
        ("System Mono", "SFNSMono.ttf", egui::FontFamily::Monospace),
    ] {
        let path = std::path::Path::new("/System/Library/Fonts").join(filename);
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.into(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.into());
        }
    }
    const MONO: &str = "JetBrains Mono";
    fonts.font_data.insert(
        MONO.into(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"))
            .into(),
    );
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .insert(0, MONO.into());
    ctx.set_fonts(fonts);
}
