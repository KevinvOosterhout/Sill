use super::{DEFAULT_FONT_SIZE, Editor, MAX_FONT_SIZE, MIN_FONT_SIZE, Split};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Appearance {
    pub(super) whitespaces: bool,
    pub(super) line_numbers: bool,
    pub(super) gutter_icons: bool,
    pub(super) indent_guides: bool,
    pub(super) breadcrumbs: bool,
    pub(super) tabs: bool,
    pub(super) compact_tabs: bool,
    pub(super) rainbow: bool,
    pub(super) blame: bool,
    pub(super) inline_diagnostics: bool,
    pub(super) scope_guides: bool,
    pub(super) sticky: bool,
    pub(super) focus_declaration: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            whitespaces: false,
            line_numbers: true,
            gutter_icons: true,
            indent_guides: true,
            breadcrumbs: true,
            tabs: true,
            compact_tabs: false,
            rainbow: true,
            blame: false,
            inline_diagnostics: true,
            scope_guides: true,
            sticky: true,
            focus_declaration: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DisplayPreferences {
    pub(crate) font_size: f32,
    pub(super) soft_wrap: bool,
    pub(super) scroll_speed: f32,
    pub(super) smooth: bool,
    pub(super) appearance: Appearance,
}

impl Default for DisplayPreferences {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_FONT_SIZE,
            soft_wrap: false,
            scroll_speed: 1.,
            smooth: true,
            appearance: Appearance::default(),
        }
    }
}

impl DisplayPreferences {
    pub(crate) fn tab_options(&self) -> (bool, bool) {
        (self.appearance.tabs, self.appearance.compact_tabs)
    }

    pub(crate) fn validate(&mut self) {
        self.scroll_speed = self.scroll_speed.clamp(0.25, 3.);
        self.font_size = self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Decoration {
    Whitespaces,
    LineNumbers,
    GutterIcons,
    IndentGuides,
    Breadcrumbs,
    Sticky,
    Rainbow,
    Blame,
    InlineDiagnostics,
    ScopeGuides,
    Declaration,
}

impl Decoration {
    const PREFERENCES: [(Self, &'static str); 10] = [
        (Self::Whitespaces, "Show whitespace"),
        (Self::LineNumbers, "Show line numbers"),
        (Self::GutterIcons, "Show gutter icons"),
        (Self::IndentGuides, "Show indent guides"),
        (Self::Breadcrumbs, "Show breadcrumbs"),
        (Self::Sticky, "Keep block headers visible while scrolling"),
        (
            Self::Blame,
            "Show Git author and commit on the current line",
        ),
        (Self::Rainbow, "Rainbow brackets"),
        (Self::InlineDiagnostics, "Show inline errors and warnings"),
        (Self::ScopeGuides, "Highlight enclosing block guide"),
    ];

    fn value(self, appearance: &mut Appearance) -> &mut bool {
        match self {
            Self::Whitespaces => &mut appearance.whitespaces,
            Self::LineNumbers => &mut appearance.line_numbers,
            Self::GutterIcons => &mut appearance.gutter_icons,
            Self::IndentGuides => &mut appearance.indent_guides,
            Self::Breadcrumbs => &mut appearance.breadcrumbs,
            Self::Blame => &mut appearance.blame,
            Self::Rainbow => &mut appearance.rainbow,
            Self::InlineDiagnostics => &mut appearance.inline_diagnostics,
            Self::ScopeGuides => &mut appearance.scope_guides,
            Self::Sticky => &mut appearance.sticky,
            Self::Declaration => &mut appearance.focus_declaration,
        }
    }
}

impl Editor {
    pub(crate) fn show_blame(&self) -> bool {
        self.display.appearance.blame
    }

    pub(crate) fn display_preferences(&self) -> DisplayPreferences {
        self.display
    }

    pub(crate) fn set_display_preferences(&mut self, preferences: DisplayPreferences) {
        self.set_font_size(preferences.font_size);
        if self.display.appearance.rainbow != preferences.appearance.rainbow {
            self.invalidate_layouts();
        }
        self.display = preferences;
    }

    pub(crate) fn toggle_decoration(&mut self, decoration: Decoration) {
        let mut preferences = self.display;
        let value = decoration.value(&mut preferences.appearance);
        *value = !*value;
        self.set_display_preferences(preferences);
    }

    pub(crate) fn decoration_preferences_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = ui
            .checkbox(&mut self.display.smooth, "Animate navigation scrolling")
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.display.scroll_speed, 0.25..=3.)
                    .step_by(0.25)
                    .suffix("×")
                    .text("Scroll speed"),
            )
            .changed();
        for (decoration, label) in Decoration::PREFERENCES {
            let value = decoration.value(&mut self.display.appearance);
            changed |= ui.checkbox(value, label).changed();
        }
        if changed {
            self.invalidate_layouts();
        }
        changed
    }

    pub(crate) fn tab_preferences(&self) -> (bool, bool) {
        let appearance = self.display.appearance;
        (appearance.tabs, appearance.compact_tabs)
    }

    pub(crate) fn set_tab_preferences(&mut self, visible: bool, compact: bool) {
        let appearance = &mut self.display.appearance;
        appearance.tabs = visible;
        appearance.compact_tabs = compact;
    }

    pub(crate) fn change_split_orientation(&mut self) {
        self.split = self.split.map(|split| match split {
            Split::Right => Split::Below,
            Split::Below => Split::Right,
        });
        self.appearance_split_ratio = 0.5;
    }

    pub(crate) fn stretch_split(&mut self, axis: Split, toward_first: bool) {
        if self.split != Some(axis) {
            return;
        }
        let delta = if toward_first { -0.10 } else { 0.10 };
        self.appearance_split_ratio = (if self.appearance_split_ratio >= 0.18 {
            self.appearance_split_ratio + delta
        } else {
            0.5 + delta
        })
        .clamp(0.18, 0.82);
        self.appearance_maximized_pane = None;
    }

    pub(crate) fn split_orientation(&self) -> Option<Split> {
        self.split
    }

    pub(crate) fn toggle_maximized_pane(&mut self) {
        if self.is_split() {
            self.appearance_maximized_pane = if self.appearance_maximized_pane.is_some() {
                None
            } else {
                Some(self.active_pane)
            };
            self.focus();
        }
    }

    pub(crate) fn open_tab_paths(&self) -> Vec<PathBuf> {
        self.panes[self.active_pane]
            .tabs
            .iter()
            .map(|&index| self.documents[index].path.clone())
            .collect()
    }

    pub(crate) fn close_matching_tabs(&mut self, paths: &[PathBuf]) {
        self.queue_close_tabs_where(self.active_pane, true, |_, _, document| {
            paths.contains(&document.path)
        });
    }

    pub(crate) fn navigation_symbols(&self) -> &[(String, crate::lsp::Span)] {
        let Some(document) = self.active_document() else {
            return &[];
        };
        if self.convenience.nav_path.as_ref() == Some(&document.path)
            && self.convenience.nav_revision == document.revision
        {
            &self.convenience.breadcrumbs
        } else {
            &[]
        }
    }
}

pub(super) fn paint_whitespace(
    painter: &egui::Painter,
    galley: &egui::Galley,
    position: egui::Pos2,
    color: egui::Color32,
) {
    let clip = painter.clip_rect();
    for row in &galley.rows {
        let top = position + row.pos.to_vec2();
        if top.y + row.size.y < clip.top() {
            continue;
        }
        if top.y > clip.bottom() {
            break;
        }
        for glyph in &row.glyphs {
            let at = egui::pos2(
                top.x + glyph.pos.x + glyph.advance_width * 0.5,
                top.y + row.size.y * 0.60,
            );
            if at.x > clip.right() {
                break;
            }
            if at.x < clip.left() {
                continue;
            }
            match glyph.chr {
                ' ' => {
                    painter.circle_filled(at, 1.0, color);
                }
                '\t' => {
                    let stroke = egui::Stroke::new(1.0_f32, color);
                    painter.line_segment(
                        [at - egui::vec2(4.0, 0.0), at + egui::vec2(4.0, 0.0)],
                        stroke,
                    );
                    painter.line_segment(
                        [at + egui::vec2(1.0, -2.0), at + egui::vec2(4.0, 0.0)],
                        stroke,
                    );
                    painter.line_segment(
                        [at + egui::vec2(1.0, 2.0), at + egui::vec2(4.0, 0.0)],
                        stroke,
                    );
                }
                _ => {}
            }
        }
    }
}
