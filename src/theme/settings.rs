use super::{EditorPalette, UiPalette, dialog, presets::ThemePreset, primary_action, rgb};
use eframe::egui::{self, Color32};
use serde::{Deserialize, Deserializer, Serialize, de::IntoDeserializer};
use std::{
    collections::{BTreeMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredTheme", into = "StoredTheme")]
pub(crate) struct Scheme {
    preset: ThemePreset,
    pub(crate) palette: EditorPalette,
    surfaces: [Option<Color32>; 7],
}

impl From<ThemePreset> for Scheme {
    fn from(preset: ThemePreset) -> Self {
        Self {
            preset,
            palette: preset.palette(),
            surfaces: [None; 7],
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredTheme {
    #[serde(deserialize_with = "read_preset")]
    preset: ThemePreset,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    colors: BTreeMap<String, HexColor>,
}

fn read_preset<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ThemePreset, D::Error> {
    let name = String::deserialize(deserializer)?;
    let preset: Result<ThemePreset, D::Error> =
        ThemePreset::deserialize(name.as_str().into_deserializer());
    Ok(preset.unwrap_or_else(|_| {
        // Older settings prefixed some preset identifiers. If the preset is
        // unavailable, use Sill as the base and apply the saved color overrides.
        match name.split_once('_').map(|(_, suffix)| suffix) {
            Some("islands_dark") => ThemePreset::IslandsDark,
            Some("islands_light") => ThemePreset::IslandsLight,
            Some("dark") => ThemePreset::ClassicDark,
            Some("light") => ThemePreset::ClassicLight,
            Some("high_contrast") => ThemePreset::HighContrast,
            _ => ThemePreset::default(),
        }
    }))
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
struct HexColor(Color32);

impl TryFrom<String> for HexColor {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let digits = value
            .strip_prefix('#')
            .filter(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("expected a six-digit RGB color such as #AABBCC")?;
        u32::from_str_radix(digits, 16)
            .map(|value| Self(rgb(value)))
            .map_err(|_| "invalid RGB color")
    }
}

impl From<HexColor> for String {
    fn from(HexColor(color): HexColor) -> Self {
        format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
    }
}

impl From<Scheme> for StoredTheme {
    fn from(scheme: Scheme) -> Self {
        let mut palette = scheme.palette;
        let mut base = scheme.preset.palette();
        let mut colors: BTreeMap<_, _> = color_fields(&mut palette)
            .into_iter()
            .zip(color_fields(&mut base))
            .filter(|((_, _, color), (_, _, original))| color != original)
            .map(|((key, _, color), _)| (key.to_owned(), HexColor(*color)))
            .collect();
        for ((key, _), color) in SURFACES.into_iter().zip(scheme.surfaces) {
            if let Some(color) = color {
                colors.insert(key.into(), HexColor(color));
            }
        }
        Self {
            preset: scheme.preset,
            colors,
        }
    }
}

impl From<StoredTheme> for Scheme {
    fn from(stored: StoredTheme) -> Self {
        let mut scheme = Self::from(stored.preset);
        for (key, _, color) in color_fields(&mut scheme.palette) {
            if let Some(value) = stored.colors.get(key) {
                *color = value.0;
            }
        }
        for ((key, _), color) in SURFACES.into_iter().zip(&mut scheme.surfaces) {
            *color = stored.colors.get(key).map(|hex| hex.0);
        }
        scheme
    }
}

const SURFACES: [(&str, &str); 7] = [
    ("panel", "Panels and dialogs"),
    ("header", "Toolbar"),
    ("tool_rail", "Tool window rails"),
    ("input", "Input fields"),
    ("control", "Buttons"),
    ("hover", "Hover"),
    ("divider", "Panel borders"),
];

fn surface_colors(colors: &mut UiPalette) -> [&mut Color32; 7] {
    [
        &mut colors.panel,
        &mut colors.header,
        &mut colors.tool_rail,
        &mut colors.inset,
        &mut colors.surface,
        &mut colors.hover,
        &mut colors.line,
    ]
}

impl Scheme {
    pub(super) fn ui_colors(self, high_contrast: bool) -> UiPalette {
        let mut colors = UiPalette::from_editor(self.palette, high_contrast);
        for (target, value) in surface_colors(&mut colors).into_iter().zip(self.surfaces) {
            if let Some(value) = value {
                *target = value;
            }
        }
        if high_contrast {
            colors.line = self.palette.muted;
        }
        colors
    }
}

fn color_fields(palette: &mut EditorPalette) -> [(&'static str, &'static str, &mut Color32); 17] {
    [
        ("background", "Background", &mut palette.background),
        ("gutter", "Gutter and tabs", &mut palette.gutter),
        ("active_line", "Current line", &mut palette.active_line),
        ("selection", "Selection", &mut palette.selection),
        ("text", "Text and caret", &mut palette.text),
        ("muted", "Line numbers and keys", &mut palette.muted),
        ("accent", "Accent", &mut palette.accent),
        ("border", "Borders and indent guides", &mut palette.border),
        ("comment", "Comments", &mut palette.comment),
        ("keyword", "Keywords", &mut palette.keyword),
        ("string", "Strings", &mut palette.string),
        ("number", "Numbers and literals", &mut palette.number),
        ("function", "Functions", &mut palette.function),
        ("type_name", "Types", &mut palette.type_name),
        ("error", "Errors", &mut palette.error),
        ("warning", "Warnings", &mut palette.warning),
        ("success", "Success", &mut palette.success),
    ]
}

impl Default for Scheme {
    fn default() -> Self {
        ThemePreset::default().into()
    }
}

#[derive(Default)]
pub(crate) struct ThemeSettings {
    active: Scheme,
    draft: Option<Scheme>,
}

impl ThemeSettings {
    pub fn sync(&mut self, scheme: Scheme) {
        if self.draft == Some(self.active) {
            self.draft = Some(scheme);
        }
        self.active = scheme;
    }

    pub fn palette(&self) -> EditorPalette {
        self.scheme().palette
    }

    pub fn scheme(&self) -> Scheme {
        self.draft.unwrap_or(self.active)
    }

    pub fn open(&mut self) {
        self.draft.get_or_insert(self.active);
    }

    pub fn close(&mut self) {
        self.draft = None;
    }

    pub fn settings_ui(&mut self, ui: &mut egui::Ui, available_height: f32) -> Option<Scheme> {
        let draft = self.draft.as_mut()?;
        let top = ui.next_widget_position().y;
        let mut save = false;
        ui.scope(|ui| {
            ui.horizontal(|ui| {
                let before = draft.preset;
                egui::ComboBox::new("editor-theme-preset", "Preset")
                    .selected_text(draft.preset.label())
                    .width(184.0)
                    .height(350.0)
                    .show_ui(ui, |ui| {
                        for preset in ThemePreset::ALL {
                            if ui
                                .selectable_value(&mut draft.preset, preset, preset.label())
                                .clicked()
                            {
                                ui.close();
                            }
                        }
                    });
                if draft.preset != before {
                    *draft = if draft.preset == self.active.preset {
                        self.active
                    } else {
                        draft.preset.into()
                    };
                }
            });
            preview(ui, *draft);
            let height =
                (available_height - (ui.next_widget_position().y - top) - 85.0).clamp(50.0, 340.0);
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.strong("Interface colors");
                    let mut colors = UiPalette::from_editor(draft.palette, false);
                    egui::Grid::new("interface-theme-colors")
                        .min_col_width(132.)
                        .show(ui, |ui| {
                            for (((key, label), value), default) in SURFACES
                                .into_iter()
                                .zip(&mut draft.surfaces)
                                .zip(surface_colors(&mut colors))
                            {
                                let name = ui.label(label);
                                ui.push_id(key, |ui| {
                                    ui.horizontal(|ui| {
                                        let color = value.unwrap_or(*default);
                                        let [r, g, b, _] = color.to_array();
                                        let mut rgb = [r, g, b];
                                        if ui
                                            .color_edit_button_srgb(&mut rgb)
                                            .labelled_by(name.id)
                                            .changed()
                                        {
                                            *value =
                                                Some(Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                                        }
                                        ui.monospace(String::from(HexColor(color)));
                                        if value.is_some() && ui.small_button("Reset").clicked() {
                                            *value = None;
                                        }
                                    });
                                });
                                ui.end_row();
                            }
                        });
                    ui.separator();
                    ui.strong("Editor colors");
                    egui::Grid::new("editor-theme-colors")
                        .min_col_width(132.0)
                        .show(ui, |ui| {
                            for (key, label, color) in color_fields(&mut draft.palette) {
                                let color_label = ui.label(label);
                                ui.push_id(key, |ui| {
                                    ui.horizontal(|ui| {
                                        let [red, green, blue, _] = color.to_array();
                                        let mut srgb = [red, green, blue];
                                        let response = ui
                                            .color_edit_button_srgb(&mut srgb)
                                            .labelled_by(color_label.id);
                                        if response.changed() {
                                            *color = Color32::from_rgb(srgb[0], srgb[1], srgb[2]);
                                        }
                                        ui.monospace(String::from(HexColor(*color)));
                                    })
                                });
                                ui.end_row();
                            }
                        });
                });
        });
        dialog::footer(ui, |ui| {
            save = primary_action(ui, *draft != self.active, "Apply").clicked();
            let base = Scheme::from(draft.preset);
            if ui
                .add_enabled(*draft != base, super::quiet_button("Reset Colors"))
                .clicked()
            {
                *draft = base;
            }
        });
        if save {
            self.active = self.draft.take().unwrap();
            Some(self.active)
        } else {
            None
        }
    }
}

fn preview(ui: &mut egui::Ui, scheme: Scheme) {
    let palette = scheme.palette;
    let colors = scheme.ui_colors(false);
    egui::Frame::new()
        .fill(palette.background)
        .stroke(egui::Stroke::new(1.0_f32, palette.border))
        .corner_radius(4)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::Frame::new()
                .fill(colors.header)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Preview").strong().color(colors.text));
                        ui.label(egui::RichText::new("sample.rs").color(colors.accent));
                    });
                });
            let lines: [&[(&str, Color32)]; 4] = [
                &[("// Theme preview", palette.comment)],
                &[
                    ("fn ", palette.keyword),
                    ("greet", palette.function),
                    ("() -> ", palette.text),
                    ("bool", palette.type_name),
                    (" {", palette.text),
                ],
                &[
                    ("    ", palette.text),
                    ("matches!", palette.accent),
                    ("(", palette.text),
                    ("42", palette.number),
                    (", ", palette.text),
                    ("0", palette.number),
                    (") || ", palette.text),
                    ("\"Hello\"", palette.string),
                    (".", palette.text),
                    ("is_empty", palette.function),
                    ("()", palette.text),
                ],
                &[("}", palette.text)],
            ];
            for (index, line) in lines.into_iter().enumerate() {
                egui::Frame::new()
                    .fill(if index == 2 {
                        palette.active_line
                    } else {
                        palette.background
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            egui::Frame::new()
                                .fill(palette.gutter)
                                .inner_margin(egui::Margin::symmetric(8, 3))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new((index + 1).to_string())
                                            .monospace()
                                            .color(palette.muted),
                                    );
                                });
                            let mut job = egui::text::LayoutJob::default();
                            for &(token, color) in line {
                                let mut format =
                                    egui::TextFormat::simple(egui::FontId::monospace(13.0), color);
                                if token == "\"Hello\"" {
                                    format.background = palette.selection;
                                }
                                job.append(token, 0.0, format);
                            }
                            ui.add(egui::Label::new(job).selectable(false));
                        });
                    });
            }
        });
}

pub(crate) fn legacy_theme_path(directory: &Path, root: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    directory
        .join("editor-themes")
        .join(format!("{:016x}.json", hasher.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphite_vibrant_only_changes_syntax_colors() -> serde_json::Result<()> {
        let mut graphite = ThemePreset::Graphite.palette();
        let scheme = Scheme::from(ThemePreset::GraphiteVibrant);
        let mut palette = scheme.palette;
        for ((key, _, color), (_, _, original)) in color_fields(&mut palette)
            .into_iter()
            .zip(color_fields(&mut graphite))
        {
            if matches!(
                key,
                "keyword" | "string" | "number" | "function" | "type_name"
            ) {
                assert_ne!(color, original, "{key}");
            } else {
                assert_eq!(color, original, "{key}");
            }
        }
        let stored = serde_json::to_value(scheme)?;
        assert_eq!(stored, serde_json::json!({"preset": "graphite_vibrant"}));
        assert_eq!(
            serde_json::from_value::<Scheme>(stored)?.palette,
            scheme.palette
        );
        Ok(())
    }

    #[test]
    fn islands_dark_has_dark_panels_and_independent_overrides() -> serde_json::Result<()> {
        let mut scheme: Scheme = serde_json::from_str(r#"{"preset":"jetbrains_islands_dark"}"#)?;
        let ui = scheme.ui_colors(false);
        assert_eq!(ui.canvas, rgb(0x191A1C));
        assert_eq!(ui.panel, rgb(0x17181B));
        assert_eq!(ui.header, rgb(0x141517));
        assert_eq!(ui.tool_rail, ui.header);
        assert_eq!(ui.surface, rgb(0x25272B));
        assert_eq!(ui.hover, rgb(0x292B30));
        assert_eq!(ui.line, rgb(0x292B2F));
        assert_eq!(ui.active, rgb(0x263D60));
        scheme.surfaces[0] = Some(rgb(0x101112));
        scheme.surfaces[6] = Some(rgb(0x161718));
        let stored = serde_json::to_value(scheme)?;
        assert_eq!(stored["colors"]["panel"], "#101112");
        let restored: Scheme = serde_json::from_value(stored)?;
        assert_eq!(restored.ui_colors(false).panel, rgb(0x101112));
        assert_eq!(restored.ui_colors(false).canvas, ui.canvas);
        assert_eq!(restored.ui_colors(true).line, scheme.palette.muted);
        assert!(
            Scheme::from(ThemePreset::IslandsLight)
                .ui_colors(false)
                .panel
                .intensity()
                > 0.5
        );
        Ok(())
    }

    #[test]
    fn storing_a_scheme_keeps_only_its_color_overrides() -> serde_json::Result<()> {
        let mut scheme = Scheme::from(ThemePreset::TokyoNightStorm);
        scheme.palette.background = rgb(0x102030);
        let bytes = serde_json::to_vec_pretty(&scheme)?;
        let stored: StoredTheme = serde_json::from_slice(&bytes)?;
        assert_eq!(stored.preset, ThemePreset::TokyoNightStorm);
        assert_eq!(stored.colors.len(), 1);
        assert_eq!(String::from(stored.colors["background"]), "#102030");
        assert_eq!(Scheme::from(stored).palette, scheme.palette);
        Ok(())
    }

    #[test]
    fn legacy_theme_preset_keeps_its_palette_and_overrides() -> serde_json::Result<()> {
        let scheme: Scheme = serde_json::from_str(
            r##"{"preset":"legacy_islands_light","colors":{"accent":"#102030"}}"##,
        )?;
        assert_eq!(scheme.preset, ThemePreset::IslandsLight);
        assert_eq!(
            scheme.palette.background,
            ThemePreset::IslandsLight.palette().background
        );
        assert_eq!(scheme.palette.accent, rgb(0x102030));
        assert_eq!(serde_json::to_value(scheme)?["preset"], "islands_light");
        Ok(())
    }

    #[test]
    fn unavailable_theme_preset_keeps_color_overrides() -> serde_json::Result<()> {
        let scheme: Scheme = serde_json::from_str(
            r##"{"preset":"unavailable_preset","colors":{"accent":"#102030"}}"##,
        )?;
        assert_eq!(scheme.preset, ThemePreset::Sill);
        assert_eq!(scheme.palette.accent, rgb(0x102030));
        Ok(())
    }

    #[test]
    fn vira_presets_have_distinct_palettes_and_saved_names() -> serde_json::Result<()> {
        let mut backgrounds = std::collections::HashSet::new();
        let mut names = Vec::new();
        for preset in ThemePreset::ALL
            .into_iter()
            .filter(|preset| preset.label().starts_with("Vira "))
        {
            let scheme = Scheme::from(preset);
            assert!(backgrounds.insert(scheme.palette.background));
            let stored = serde_json::to_value(StoredTheme::from(scheme))?;
            names.push(stored["preset"].as_str().unwrap().to_owned());
            let restored = Scheme::from(serde_json::from_value::<StoredTheme>(stored)?);
            assert_eq!(restored.preset, preset);
            assert_eq!(restored.palette, scheme.palette);
        }
        assert_eq!(
            names,
            [
                "vira_teal",
                "vira_ocean",
                "vira_carbon",
                "vira_palenight",
                "vira_graphene",
                "vira_deepforest",
                "vira_clay",
                "vira_sand",
                "vira_montana",
                "vira_anthracite",
            ]
        );
        Ok(())
    }
}
