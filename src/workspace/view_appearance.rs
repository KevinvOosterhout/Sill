use super::{Workspace, WorkspaceAction};
use crate::{editing::EditorCommand, theme};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

pub(super) mod sampling;

const ASSISTANT_DURATION: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Presentation,
    Zen,
    Compact,
    Assistant,
    Widget(Widget),
}

macro_rules! widget_items {
    ($( $name:ident => $label:literal ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub(super) enum Widget { $( $name ),+ }

        impl Widget {
            fn label(self) -> &'static str {
                match self { $( Self::$name => $label ),+ }
            }
        }

        impl Action {
            pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
                ("Toggle Presentation Mode", Self::Presentation),
                ("Toggle Zen Mode", Self::Zen),
                ("Compact Mode", Self::Compact),
                ("Presentation Assistant", Self::Assistant),
                $( (concat!("Status Widget: ", $label), Self::Widget(Widget::$name)) ),+
            ];
        }
    };
}

widget_items! {
    LanguageServices => "Language Services",
    Indentation => "Indentation",
    FileSystemSync => "File System Sync",
    Position => "Line:Column Number",
    LineSeparator => "Line Separator",
    FileEncoding => "File Encoding",
    PowerSave => "Power Save Mode",
    SelectionMode => "Editor Selection Mode",
    ReadOnly => "Read-Only Attribute",
    Notifications => "Notifications",
    Memory => "Memory Indicator",
    Settings => "IDE and Project Settings",
    JsonSchema => "JSON Schema",
    GitBranch => "Git Branch",
    IncomingChanges => "Incoming Changes",
    Deployment => "Default Deployment Server",
    RustContext => "Rust Resolve Context",
    RustLinter => "Rust External Linter",
    Aggregator => "Aggregator",
    GridPosition => "Grid Position",
    McpServer => "MCP Server",
    Suggestions => "Next Edit Suggestions",
    ClaudeUsage => "Claude Usage",
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Normal,
    Presentation,
    Zen,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExternalLinter {
    #[default]
    Check,
    Clippy,
}

impl ExternalLinter {
    fn label(self) -> &'static str {
        match self {
            Self::Check => "Cargo Check",
            Self::Clippy => "Clippy",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Interface {
    visible: BTreeSet<Widget>,
    compact: bool,
    extra_compact: bool,
    font_size: u8,
    pub(super) hide_branch: bool,
    pub(super) hide_tasks: bool,
    pub(super) hide_search_path: bool,
    assistant: bool,
}

impl Default for Interface {
    fn default() -> Self {
        use Widget::*;
        Self {
            visible: BTreeSet::from([
                LanguageServices,
                Position,
                LineSeparator,
                FileEncoding,
                Indentation,
            ]),
            compact: false,
            extra_compact: false,
            font_size: 14,
            hide_branch: false,
            hide_tasks: false,
            hide_search_path: false,
            assistant: false,
        }
    }
}

impl Interface {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Density");
            for (label, compact, extra) in [
                ("Comfortable", false, false),
                ("Compact", true, false),
                ("Extra compact", true, true),
            ] {
                if ui
                    .selectable_label(
                        self.compact == compact && (!compact || self.extra_compact == extra),
                        label,
                    )
                    .clicked()
                {
                    self.compact = compact;
                    self.extra_compact = extra;
                }
            }
        });
        ui.add(
            egui::Slider::new(&mut self.font_size, 11..=18)
                .text("Interface font size")
                .suffix(" pt"),
        );
        ui.collapsing("Main toolbar", |ui| {
            for (label, hide) in [
                ("Git branch", &mut self.hide_branch),
                ("Run controls", &mut self.hide_tasks),
                ("Search path", &mut self.hide_search_path),
            ] {
                let mut visible = !*hide;
                if ui.checkbox(&mut visible, label).changed() {
                    *hide = !visible;
                }
            }
            ui.weak("Hidden actions remain available through Find Action.");
        });
    }

    pub(super) fn apply_style(&self, ctx: &egui::Context, presentation: bool) {
        if !self.compact && !presentation && self.font_size == 14 {
            return;
        }
        ctx.style_mut(|style| {
            let delta = f32::from(self.font_size.clamp(11, 18)) - 14.;
            for (key, font) in &mut style.text_styles {
                if *key != egui::TextStyle::Monospace {
                    font.size = (font.size + delta).max(10.);
                }
            }
            if presentation {
                for font in style.text_styles.values_mut() {
                    font.size *= 1.35;
                }
                style.spacing.interact_size.y = style.spacing.interact_size.y.max(31.0);
            } else if self.compact && self.extra_compact {
                style.spacing.item_spacing = egui::vec2(4., 2.);
                style.spacing.button_padding = egui::vec2(4., 1.);
                style.spacing.interact_size.y = 20.;
                style.spacing.menu_margin = egui::Margin::same(3);
            } else if self.compact {
                style.spacing.item_spacing *= 0.66;
                style.spacing.button_padding *= 0.7;
                style.spacing.interact_size.y = 22.0;
                style.spacing.menu_margin = egui::Margin::same(5);
            }
        });
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    rust_linter: ExternalLinter,
}

#[derive(Default)]
pub(super) struct State {
    prefs: Preferences,
    pub(super) interface: Interface,
    mode: Mode,
    fullscreen_before_mode: Option<bool>,
    latest_command: Option<(String, String, Instant)>,
    sample: sampling::State,
    dialog: Option<Detail>,
}

struct Detail {
    title: &'static str,
    body: String,
    copy: Option<String>,
}

impl State {
    pub(super) fn sync_interface(&mut self, interface: &Interface) {
        if self.interface != *interface {
            if !interface.assistant {
                self.latest_command = None;
            }
            self.interface = interface.clone();
        }
    }

    pub(super) fn clean_layout(&self) -> bool {
        self.mode != Mode::Normal
    }

    pub(super) fn editor_scale(&self) -> f32 {
        if self.mode == Mode::Presentation {
            1.65
        } else {
            1.0
        }
    }

    pub(super) fn apply_style(&self, ctx: &egui::Context) {
        self.interface
            .apply_style(ctx, self.mode == Mode::Presentation);
    }

    pub(super) fn preferences(&self) -> Preferences {
        self.prefs.clone()
    }

    pub(super) fn load_preferences(&mut self, prefs: Preferences) {
        self.prefs = prefs;
    }

    fn switch_mode(&mut self, requested: Mode, ctx: &egui::Context) {
        if self.mode == requested {
            self.mode = Mode::Normal;
            if let Some(fullscreen) = self.fullscreen_before_mode.take() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
            }
        } else {
            if self.mode == Mode::Normal {
                let fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
                self.fullscreen_before_mode = Some(fullscreen);
                if !fullscreen {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                }
            }
            self.mode = requested;
        }
    }
}

impl Workspace {
    pub(super) fn view_appearance_enabled(&self, _action: Action) -> bool {
        true
    }

    pub(super) fn view_appearance_checked(&self, action: Action) -> bool {
        let appearance = &self.view_appearance;
        match action {
            Action::Presentation => appearance.mode == Mode::Presentation,
            Action::Zen => appearance.mode == Mode::Zen,
            Action::Compact => appearance.interface.compact,
            Action::Assistant => appearance.interface.assistant,
            Action::Widget(widget) => appearance.interface.visible.contains(&widget),
        }
    }

    pub(super) fn run_view_appearance(&mut self, action: Action, ctx: &egui::Context) {
        let appearance = &mut self.view_appearance;
        match action {
            Action::Presentation => appearance.switch_mode(Mode::Presentation, ctx),
            Action::Zen => appearance.switch_mode(Mode::Zen, ctx),
            Action::Compact => appearance.interface.compact ^= true,
            Action::Assistant => {
                appearance.interface.assistant ^= true;
                appearance.latest_command = None;
            }
            Action::Widget(widget) => {
                if !appearance.interface.visible.remove(&widget) {
                    appearance.interface.visible.insert(widget);
                }
            }
        }
        self.editor
            .set_workspace_font_scale(appearance.editor_scale());
        if matches!(action, Action::Presentation | Action::Zen) {
            self.editor.focus();
        } else {
            super::appearance_settings::edit(ctx, |prefs| {
                prefs.interface = appearance.interface.clone();
            });
        }
        ctx.request_repaint();
    }

    pub(super) fn record_view_menu_command(&mut self, name: &str, shortcut: &str) {
        if self.view_appearance.interface.assistant {
            let keys = self.keymap.shortcut_label(name, shortcut);
            self.record_view_command(name, keys);
        }
    }

    pub(super) fn view_assistant_enabled(&self) -> bool {
        self.view_appearance.interface.assistant
    }

    pub(super) fn record_view_command(&mut self, name: &str, shortcut: String) {
        if self.view_appearance.interface.assistant && name != "Presentation Assistant" {
            self.view_appearance.latest_command = Some((
                name.to_owned(),
                shortcut,
                Instant::now() + ASSISTANT_DURATION,
            ));
        }
    }

    pub(super) fn view_appearance_open(&self) -> bool {
        self.view_appearance.dialog.is_some()
    }

    pub(super) fn view_appearance_ui(&mut self, ctx: &egui::Context) {
        self.poll_view_status(ctx);
        let appearance = &mut self.view_appearance;
        if let Some((name, shortcut, expires)) = &appearance.latest_command {
            if let Some(remaining) = expires.checked_duration_since(Instant::now()) {
                egui::Area::new(egui::Id::new((
                    &self.project.root,
                    "presentation-assistant",
                )))
                .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -44.0))
                .order(egui::Order::Foreground)
                .interactable(false)
                .show(ctx, |ui| {
                    theme::tool_window_frame(ctx).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.strong(name);
                            if !shortcut.is_empty() {
                                ui.monospace(shortcut);
                            }
                        });
                    });
                });
                ctx.request_repaint_after(remaining);
            } else {
                appearance.latest_command = None;
            }
        }
        if let Some(detail) = &appearance.dialog {
            let modal = theme::dialog::show(
                ctx,
                egui::Id::new("workspace-status-details"),
                500.0,
                |ui| {
                    let close = theme::dialog::header(ui, detail.title);
                    ui.label(egui::RichText::new(&detail.body).size(14.0));
                    if let Some(copy) = &detail.copy
                        && ui.button("Copy").clicked()
                    {
                        ui.ctx().copy_text(copy.clone());
                    }
                    close
                },
            );
            if modal.inner || modal.should_close() {
                appearance.dialog = None;
                self.editor.focus();
            }
        }
    }

    fn poll_view_status(&mut self, ctx: &egui::Context) {
        let appearance = &mut self.view_appearance;
        if appearance.clean_layout() || !self.window_menu.status() {
            appearance.sample.stop();
            return;
        }
        appearance.sample.poll(
            &self.project.root,
            self.editor.active_document(),
            &appearance.interface.visible,
            self.git.branch(),
            ctx,
        );
    }
}

#[derive(Clone)]
struct Badge {
    label: String,
    hint: String,
}

impl Badge {
    fn new(label: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            hint: hint.into(),
        }
    }
}

impl Workspace {
    pub(super) fn view_status_widgets(&mut self, ui: &mut egui::Ui) {
        let mut badges = self
            .view_appearance
            .interface
            .visible
            .iter()
            .filter_map(|&widget| self.view_badge(widget).map(|badge| (widget, badge)))
            .collect::<Vec<_>>();
        // This row is laid out from the right edge towards the activity area.
        badges.sort_by_key(|(widget, _)| match widget {
            Widget::LanguageServices => 0,
            Widget::Indentation => 1,
            Widget::FileEncoding => 2,
            Widget::LineSeparator => 3,
            Widget::Position => 4,
            _ => 5,
        });
        let mut hidden = Vec::new();
        for (widget, badge) in badges {
            if ui.available_width() < 165.0 {
                hidden.push((widget, badge));
                continue;
            }
            self.view_status_widget(ui, widget, &badge, false);
        }
        if !hidden.is_empty() && ui.available_width() >= 26.0 {
            theme::menu_button(ui, "⋯", |ui| {
                for (widget, badge) in hidden {
                    self.view_status_widget(ui, widget, &badge, true);
                }
            })
            .on_hover_text("More status widgets");
        }
    }

    fn view_badge(&self, widget: Widget) -> Option<Badge> {
        use Widget::*;
        let sample = &self.view_appearance.sample;
        let active = self.editor.active_document();
        let file = sample.file(active);
        let project = sample.project(self.git.branch());
        let format = || self.editor.active_format();
        let badge = match widget {
            LanguageServices => {
                let (language, _, _) = format()?;
                let status = self.intelligence.menu_status(&self.editor);
                let label = if status == "Code intelligence" {
                    language.to_owned()
                } else {
                    format!("• {language}")
                };
                Badge::new(label, status)
            }
            Indentation => {
                let width = self.editor.active_indent_width()?;
                Badge::new(
                    format!("{width} spaces"),
                    format!("The editor inserts {width} spaces when indenting this file."),
                )
            }
            FileSystemSync => {
                let dirty = self.editor.has_dirty();
                Badge::new(
                    if dirty { "Unsaved" } else { "File sync" },
                    "Refresh files from disk and keep unsaved edits.",
                )
            }
            Position => {
                let (line, column) = self.editor.cursor_position()?;
                Badge::new(format!("{line}:{column}"), "Go to Line")
            }
            LineSeparator => Badge::new(format()?.2, "Convert Line Separators"),
            FileEncoding => Badge::new(format()?.1, "Change File Encoding"),
            PowerSave => Badge::new(
                if self.intelligence.power_save() {
                    "Power save on"
                } else {
                    "Power save off"
                },
                "Toggle Power Save Mode",
            ),
            SelectionMode => {
                active?;
                Badge::new(
                    if self.editor.column_selection_mode() {
                        "Column"
                    } else {
                        "Selection"
                    },
                    "Toggle Column Selection Mode",
                )
            }
            ReadOnly => {
                let read_only = file?.read_only?;
                Badge::new(
                    if read_only { "Read-only" } else { "Writable" },
                    "Toggle File Read-Only Attribute",
                )
            }
            Notifications => Badge::new("Notices", "Show Notifications"),
            Memory => {
                let peak = project?.peak_memory?;
                Badge::new(
                    format!("{:.0} MiB", peak as f64 / (1024.0 * 1024.0)),
                    "Peak resident memory for the Sill process",
                )
            }
            Settings => Badge::new("Settings", "IDE and Project Settings"),
            JsonSchema => {
                let schema = file?.schema.as_ref()?;
                let label = schema.as_deref().map_or_else(
                    || "No JSON schema".into(),
                    |reference| {
                        reference
                            .rsplit(['/', '\\'])
                            .find(|part| !part.is_empty())
                            .unwrap_or(reference)
                            .to_owned()
                    },
                );
                Badge::new(
                    label,
                    schema
                        .as_deref()
                        .unwrap_or("This JSON document has no $schema reference."),
                )
            }
            GitBranch => {
                let reference = self.git.branch()?;
                Badge::new(
                    reference,
                    format!("Git · {reference} — Open Git tool window"),
                )
            }
            IncomingChanges => {
                let repository = project?.incoming?;
                Badge::new(
                    format!("↓{} ↑{}", repository.behind, repository.ahead),
                    "Tracking-branch divergence from the last local fetch",
                )
            }
            Deployment => Badge::new(self.deployment_default_name()?, "Default Deployment Server"),
            RustContext
                if active
                    .is_some_and(|doc| doc.path.extension().is_some_and(|ext| ext == "rs")) =>
            {
                let cargo = self.language_tools.cargo_workspace()?;
                let current = &active?.path;
                let member = cargo
                    .members
                    .iter()
                    .filter(|member| {
                        member
                            .manifest_path
                            .parent()
                            .is_some_and(|path| current.starts_with(path))
                    })
                    .max_by_key(|member| member.manifest_path.components().count());
                if let Some(member) = member {
                    let target = member
                        .targets
                        .iter()
                        .find(|target| target.source_path == *current);
                    let name = &member.name;
                    Badge::new(
                        name,
                        target.map_or_else(
                            || format!("Cargo package {name}"),
                            |target| {
                                format!("Cargo package {name} · {} ({})", target.name, target.kind)
                            },
                        ),
                    )
                } else {
                    Badge::new("Cargo workspace", cargo.root.display().to_string())
                }
            }
            RustContext => return None,
            RustLinter => {
                self.language_tools.cargo_workspace()?;
                Badge::new(
                    self.view_appearance.prefs.rust_linter.label(),
                    "Choose and run an external Rust linter",
                )
            }
            Aggregator => {
                let stats = file?.grid?.stats;
                Badge::new(
                    if let Some(sum) = stats.sum {
                        format!("Σ {sum:.2}")
                    } else {
                        format!("{} cells", stats.count)
                    },
                    "Aggregate the selected CSV or TSV cells",
                )
            }
            GridPosition => {
                let grid = file?.grid?;
                Badge::new(
                    format!("R{} C{}", grid.row, grid.column),
                    "CSV or TSV cell at the caret",
                )
            }
            McpServer => {
                let count = project?.mcp_servers?;
                Badge::new(format!("MCP {count}"), "Project MCP server configurations")
            }
            Suggestions => {
                active?;
                Badge::new(
                    if self.has_inline_proposal() {
                        "Suggestion ready"
                    } else {
                        "Suggestion"
                    },
                    "Request or accept a local inline proposal",
                )
            }
            ClaudeUsage => {
                let usage = project?.claude?;
                Badge::new(
                    format!(
                        "Claude {} tok",
                        format_tokens(usage.input.saturating_add(usage.output))
                    ),
                    "Measured tokens in recent local Claude Code turns for this project",
                )
            }
        };
        Some(badge)
    }

    fn view_status_widget(
        &mut self,
        ui: &mut egui::Ui,
        widget: Widget,
        badge: &Badge,
        overflow: bool,
    ) {
        use Widget::*;
        let label = if overflow {
            format!("{} · {}", widget.label(), badge.label)
        } else {
            badge.label.clone()
        };
        let mut action = None;
        if matches!(
            widget,
            LanguageServices | LineSeparator | Settings | RustLinter | IncomingChanges
        ) {
            ui.push_id(widget as u8, |ui| {
                theme::menu_button(ui, short_label(&label, overflow), |ui| match widget {
                    LanguageServices => {
                        let status = self.intelligence.menu_status(&self.editor);
                        self.intelligence.menu_contents(
                            ui,
                            &mut self.editor,
                            &self.project.root,
                            &status,
                            |name, default| self.keymap.shortcut_label(name, default),
                        );
                    }
                    LineSeparator => {
                        for (name, ending) in [
                            ("LF", super::file_menu::Action::Lf),
                            ("CRLF", super::file_menu::Action::CrLf),
                            ("CR", super::file_menu::Action::Cr),
                        ] {
                            if ui.button(name).clicked() {
                                action = Some(WorkspaceAction::FileMenu(ending));
                                ui.close();
                            }
                        }
                    }
                    Settings => {
                        if ui.button("Preferences…").clicked() {
                            action = Some(WorkspaceAction::Preferences);
                            ui.close();
                        }
                    }
                    RustLinter => self.view_rust_linter(ui),
                    IncomingChanges => {
                        if let Some(status) = self
                            .view_appearance
                            .sample
                            .project(self.git.branch())
                            .and_then(|project| project.incoming)
                        {
                            ui.label(format!(
                                "{} incoming · {} outgoing",
                                status.behind, status.ahead
                            ));
                        }
                        ui.label("Based on the locally tracked upstream branch.");
                        let fetch = WorkspaceAction::Git(crate::git::ShortcutAction::Fetch);
                        if ui
                            .add_enabled(self.action_enabled(fetch), egui::Button::new("Fetch Git"))
                            .clicked()
                        {
                            action = Some(fetch);
                            ui.close();
                        }
                    }
                    _ => unreachable!(),
                })
                .on_hover_text(&badge.hint);
            });
        } else {
            let label = short_label(&label, overflow);
            if widget == GitBranch {
                self.git.branch_widget(ui, &label, self.editor.has_dirty());
                return;
            }
            let response = ui.add(theme::quiet_button(&label));
            if response.on_hover_text(&badge.hint).clicked() {
                action = self.widget_action(widget);
                if overflow {
                    ui.close();
                }
            }
        }
        if let Some(action) = action
            && self.action_enabled(action)
        {
            self.run_action(action, ui.ctx());
        }
    }

    fn view_rust_linter(&mut self, ui: &mut egui::Ui) {
        let selected = &mut self.view_appearance.prefs.rust_linter;
        let before = *selected;
        ui.selectable_value(selected, ExternalLinter::Check, "Cargo Check");
        ui.selectable_value(selected, ExternalLinter::Clippy, "Clippy");
        let selected = *selected;
        if selected != before {
            self.save_navigation_state();
        }
        if ui.button(format!("Run {}", selected.label())).clicked() {
            if let Some(cargo) = self.language_tools.cargo_workspace() {
                let config = match selected {
                    ExternalLinter::Check => cargo.check_config(),
                    ExternalLinter::Clippy => cargo.lint_config(),
                };
                self.start_cargo_task(&config, false);
            }
            ui.close();
        }
    }

    fn widget_action(&mut self, widget: Widget) -> Option<WorkspaceAction> {
        use super::{deployment_menu, edit_menu, file_menu, mcp_menu, menus, window_menu};
        use Widget::*;
        match widget {
            FileSystemSync => Some(WorkspaceAction::RefreshProject),
            Position => Some(WorkspaceAction::GoToLine),
            FileEncoding => Some(WorkspaceAction::FileMenu(file_menu::Action::Encoding)),
            PowerSave => Some(WorkspaceAction::FileMenu(file_menu::Action::PowerSave)),
            SelectionMode => Some(WorkspaceAction::Editor(EditorCommand::ToggleColumnMode)),
            ReadOnly => Some(WorkspaceAction::FileMenu(file_menu::Action::ReadOnly)),
            Notifications => Some(WorkspaceAction::WindowMenu(
                window_menu::Action::Notifications,
            )),
            Deployment => Some(WorkspaceAction::DeploymentMenu(
                deployment_menu::Action::Config,
            )),
            RustContext => Some(WorkspaceAction::Menu(menus::Action::Cargo)),
            GridPosition => Some(WorkspaceAction::EditMenu(edit_menu::Action::ViewTable)),
            McpServer => Some(WorkspaceAction::McpMenu(mcp_menu::Action::List)),
            Suggestions => Some(WorkspaceAction::CodeMenu(self.inline_proposal_action())),
            Indentation | JsonSchema | Memory | Aggregator | ClaudeUsage => {
                self.open_widget_detail(widget);
                None
            }
            _ => None,
        }
    }

    fn open_widget_detail(&mut self, widget: Widget) {
        use Widget::*;
        let sample = &self.view_appearance.sample;
        let file = sample.file(self.editor.active_document());
        let project = sample.project(self.git.branch());
        let (body, copy) = match widget {
            Indentation => (
                format!(
                    "The active language uses {} spaces per indent. The editor uses this width for Tab, indentation, and formatting assistance.",
                    self.editor.active_indent_width().unwrap_or(4)
                ),
                None,
            ),
            JsonSchema => {
                let reference = file.and_then(|sample| sample.schema.clone().flatten());
                (reference.clone().unwrap_or_else(|| "The active JSON document has no $schema property. Add a $schema property with a URI to associate a schema.".into()), reference)
            }
            Memory => {
                if let Some(bytes) = project.and_then(|project| project.peak_memory) {
                    (
                        format!(
                            "Peak resident memory for the Sill process is {:.1} MiB.",
                            bytes as f64 / (1024.0 * 1024.0)
                        ),
                        None,
                    )
                } else {
                    ("Memory data is unavailable on this platform.".into(), None)
                }
            }
            Aggregator => {
                if let Some(grid) = file.and_then(|file| file.grid) {
                    let stats = grid.stats;
                    let mut text = format!("{} cells · {} numeric", stats.count, stats.numeric);
                    if let Some(sum) = stats.sum {
                        text.push_str(&format!(
                            "\nSum {sum}\nAverage {}\nMinimum {}\nMaximum {}",
                            sum / stats.numeric as f64,
                            stats.minimum,
                            stats.maximum
                        ));
                        return self.show_view_detail(widget, text, Some(sum.to_string()));
                    }
                    (text, None)
                } else {
                    (
                        "Open a CSV or TSV file to aggregate selected cells.".into(),
                        None,
                    )
                }
            }
            ClaudeUsage => {
                if let Some(usage) = project.and_then(|project| project.claude) {
                    (
                        format!(
                            "Input tokens {}\nOutput tokens {}\nCache read tokens {}\nCache creation tokens {}\n\n{} recent recorded assistant turns in this project. Quotas are reported by Claude Code.",
                            usage.input,
                            usage.output,
                            usage.cache_read,
                            usage.cache_creation,
                            usage.turns
                        ),
                        None,
                    )
                } else {
                    (
                        "There are no recent local Claude Code usage records for this project."
                            .into(),
                        None,
                    )
                }
            }
            _ => return,
        };
        self.show_view_detail(widget, body, copy);
    }

    fn show_view_detail(&mut self, widget: Widget, body: String, copy: Option<String>) {
        self.view_appearance.dialog = Some(Detail {
            title: widget.label(),
            body,
            copy,
        });
    }
}

pub(super) fn short_label(label: &str, wide: bool) -> String {
    let max = if wide { 85 } else { 23 };
    if let Some((end, _)) = label.char_indices().nth(max) {
        format!("{}…", &label[..end])
    } else {
        label.to_owned()
    }
}

fn format_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}m", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_modes_restores_original_fullscreen_state() {
        let ctx = egui::Context::default();
        let mut state = State::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            state.switch_mode(Mode::Presentation, ctx);
            assert!(state.clean_layout());
            assert!(state.editor_scale() > 1.0);
            state.switch_mode(Mode::Zen, ctx);
            assert_eq!(state.editor_scale(), 1.0);
            state.switch_mode(Mode::Zen, ctx);
            assert!(!state.clean_layout());
        });
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert_eq!(
            commands.as_slice(),
            [
                egui::ViewportCommand::Fullscreen(true),
                egui::ViewportCommand::Fullscreen(false)
            ]
        );
    }

    #[test]
    fn widget_command_changes_the_real_workspace_footer() -> std::io::Result<()> {
        let folder = tempfile::tempdir()?;
        let root = folder.path().canonicalize()?;
        let path = root.join("workspace-status.txt");
        std::fs::write(&path, "status sample\n")?;
        let mut workspace = Workspace::new(crate::project::Project::open(&root)?);
        workspace.editor.open(&path)?;
        let mut artwork = crate::artwork::ArtworkCache::default();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::apply_style(&ctx);
        let mut frame_has_position = |toggle| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1024.0, 700.0),
                )),
                ..egui::RawInput::default()
            };
            let output = ctx.run(input, |ctx| {
                if toggle {
                    workspace.run_action(
                        WorkspaceAction::ViewAppearance(Action::Widget(Widget::Position)),
                        ctx,
                    );
                }
                workspace.ui(ctx, &mut artwork);
            });
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            let bounds = |label: &str| {
                nodes.iter().find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
            };
            let health = bounds("Health").unwrap();
            assert!(health.height() >= f64::from(theme::CONTROL_HEIGHT));
            assert!(health.y1 < 700.0);
            bounds("1:1").is_some_and(|position| {
                assert_eq!(position.y0, health.y0);
                assert_eq!(position.y1, health.y1);
                true
            })
        };
        assert!(frame_has_position(false));
        assert!(!frame_has_position(true));
        assert!(frame_has_position(true));
        Ok(())
    }

    #[test]
    fn view_preferences_round_trip_without_starting_fullscreen() {
        let mut state = State::default();
        state.interface.compact = true;
        state.interface.assistant = true;
        state.interface.visible.insert(Widget::ReadOnly);
        state.mode = Mode::Zen;
        let serialized = serde_json::to_string(&state.interface).unwrap();
        let restored = State {
            interface: serde_json::from_str(&serialized).unwrap(),
            ..State::default()
        };
        assert!(restored.interface.compact && restored.interface.assistant);
        assert!(restored.interface.visible.contains(&Widget::ReadOnly));
        assert!(!restored.clean_layout());
    }
}
