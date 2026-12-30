use super::{Dock, Workspace, WorkspaceAction};
use crate::{
    editor::EditorAction,
    icons::{self, Icon},
    theme::{self, quiet_button},
};
use eframe::egui;
use std::{collections::HashMap, sync::OnceLock};

mod catalog;
use catalog::MENUS;

#[cfg(target_os = "macos")]
pub(crate) mod macos;

const MENU_HEIGHT: f32 = 30.0;

type Command = (&'static str, WorkspaceAction);

struct Menu {
    label: &'static str,
    entries: &'static [Entry],
}

#[derive(Clone, Copy)]
enum Entry {
    Submenu(&'static str, &'static [Entry]),
    Command(&'static str, &'static str),
    Separator,
    LanguageServer,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    GettingStarted,
    Shortcuts,
    OpenProjects,
    CloseProject,
    Quit,
    LocalHistory,
    ProjectHistory,
    ToggleFocusLayout,
    OpenRight,
    FormatCargo,
    AttachProcess,
    RunCoverage,
    GitPullRequests,
    Hosting(crate::git::ProviderAction),
    ConfigureTasks,
    FullScreen,
    Minimize,
    Maximize,
    SaveAs,
    CopyPath,
    CopyProjectPath,
    CopyGitPath,
    CopyFileName,
    GitRefresh,
    GitLog,
    GitBlame,
    GitStashes,
    Cargo,
    PythonInterpreter,
}

impl Action {
    pub(super) const ITEMS: [(&'static str, &'static str, WorkspaceAction); 32] = [
        Self::spec("Getting Started", Self::GettingStarted),
        Self::spec("Keyboard Shortcuts…", Self::Shortcuts),
        Self::spec("Open Projects…", Self::OpenProjects),
        Self::spec("Close Project", Self::CloseProject),
        Self::spec("Quit", Self::Quit),
        Self::spec("Local History…", Self::LocalHistory),
        Self::spec("Project History…", Self::ProjectHistory),
        Self::spec("Toggle Distraction-Free Mode", Self::ToggleFocusLayout),
        Self::spec("Open Active File in Right Split", Self::OpenRight),
        Self::spec("Format Cargo Project", Self::FormatCargo),
        Self::spec("Attach to Process…", Self::AttachProcess),
        Self::spec("Run Tests with Coverage", Self::RunCoverage),
        Self::spec("Show Git Pull Requests", Self::GitPullRequests),
        Self::spec(
            "Create GitHub Pull Request…",
            Self::Hosting(crate::git::ProviderAction::Pull),
        ),
        Self::spec(
            "Create GitLab Merge Request…",
            Self::Hosting(crate::git::ProviderAction::Merge),
        ),
        Self::spec(
            "View GitLab Merge Requests",
            Self::Hosting(crate::git::ProviderAction::List),
        ),
        (
            "Select All Text",
            "",
            WorkspaceAction::Editor(crate::editing::EditorCommand::SelectAll),
        ),
        Self::spec("Configure Tasks…", Self::ConfigureTasks),
        Self::spec("Toggle Full Screen", Self::FullScreen),
        Self::spec("Minimize Window", Self::Minimize),
        Self::spec("Zoom Window", Self::Maximize),
        Self::spec("Save As…", Self::SaveAs),
        Self::spec("Copy Absolute Path", Self::CopyPath),
        Self::spec("Copy Project-Relative Path", Self::CopyProjectPath),
        Self::spec("Copy Repository-Relative Path", Self::CopyGitPath),
        Self::spec("Copy File Name", Self::CopyFileName),
        Self::spec("Refresh Git", Self::GitRefresh),
        (
            "Show Git Log",
            super::GIT_SHORTCUT,
            WorkspaceAction::Menu(Self::GitLog),
        ),
        Self::spec("Annotate with Git Blame", Self::GitBlame),
        Self::spec("Show Git Stashes", Self::GitStashes),
        Self::spec("Toggle Cargo", Self::Cargo),
        Self::spec("Python Interpreter…", Self::PythonInterpreter),
    ];

    const fn spec(
        label: &'static str,
        action: Self,
    ) -> (&'static str, &'static str, WorkspaceAction) {
        (label, "", WorkspaceAction::Menu(action))
    }
}

fn commands() -> &'static HashMap<&'static str, Command> {
    static COMMANDS: OnceLock<HashMap<&'static str, Command>> = OnceLock::new();
    COMMANDS.get_or_init(|| {
        Workspace::command_specs()
            .into_iter()
            .chain(
                EditorAction::CLIPBOARD_ITEMS
                    .iter()
                    .map(|&(name, shortcut, action)| {
                        (name, shortcut, WorkspaceAction::EditorTool(action))
                    }),
            )
            .map(|(name, shortcut, action)| (name, (shortcut, action)))
            .collect()
    })
}

impl Workspace {
    pub(super) fn getting_started_ui(&mut self, ctx: &egui::Context) {
        if !self.getting_started {
            return;
        }
        let mut selected = None;
        let response = theme::dialog::show(ctx, egui::Id::new("getting-started"), 520., |ui| {
            let close = theme::dialog::header(ui, "Getting Started");
            ui.strong(&self.project.name);
            ui.weak(format!(
                "{} task configurations · {}",
                self.project.configs.len(),
                self.search.index_status()
            ));
            if let Some(error) = &self.project.config_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            egui::ScrollArea::vertical()
                .max_height(theme::dialog::remaining_height(ui, 8.).clamp(100., 490.))
                .show(ui, |ui| {
                    let recommended = &self.project.recommendations;
                    if !recommended.is_empty() {
                        ui.strong("Recommended for this project");
                    }
                    let common = [
                        (
                            "Project Health",
                            "Check tool paths, language servers, and indexed folders.",
                        ),
                        (
                            "Quick Open…",
                            "Open a file by name or enter a path with a line number.",
                        ),
                        (
                            "Search Everywhere…",
                            "Find files, symbols, and commands in this project.",
                        ),
                        ("Find Action…", "Search for a command and see its shortcut."),
                        (
                            "Run Anything…",
                            "Choose a detected task or a saved configuration to run.",
                        ),
                        (
                            "Configure Tasks…",
                            "Set a working directory, arguments, or environment.",
                        ),
                        ("Show Git Log", "Explore branch history and inspect diffs."),
                        (
                            "Keymap…",
                            "Choose a shortcut preset or customize a binding.",
                        ),
                        (
                            "Keyboard Shortcuts…",
                            "Search the active keymap by key or action, then run a command.",
                        ),
                    ];
                    for (index, (name, hint)) in recommended
                        .iter()
                        .copied()
                        .chain(
                            common
                                .into_iter()
                                .filter(|(name, _)| !recommended.iter().any(|(n, _)| n == name)),
                        )
                        .enumerate()
                    {
                        if index == recommended.len() {
                            ui.separator();
                            ui.strong("Explore Sill");
                        }
                        let (shortcut, action) = commands()[name];
                        ui.separator();
                        let button = egui::Button::new(name)
                            .shortcut_text(self.keymap.shortcut_label(name, shortcut));
                        if ui
                            .add_enabled(self.action_enabled(action), button)
                            .clicked()
                        {
                            selected = Some((name, action));
                        }
                        ui.weak(self.action_unavailable_reason(action).unwrap_or(hint));
                    }
                });
            close
        });
        if let Some((name, action)) = selected {
            self.search.actions.record(name);
            self.getting_started = false;
            self.run_action(action, ctx);
            ctx.request_repaint();
        } else if response.inner || response.should_close() {
            self.getting_started = false;
            self.editor.focus();
        }
    }

    pub(super) fn main_menu(&mut self, ctx: &egui::Context, enabled: bool, inset: f32) {
        egui::TopBottomPanel::top("workspace-main-menu")
            .show_separator_line(false)
            .exact_height(MENU_HEIGHT)
            .frame(
                egui::Frame::new()
                    .fill(theme::colors(ctx).header)
                    .inner_margin(egui::Margin::symmetric(theme::PANEL_INSET, 2)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if inset > 0.0 {
                        ui.add_space(inset);
                    }
                    ui.add_enabled_ui(enabled, |ui| self.menu_bar(ui));
                });
            });
    }

    pub(super) fn menu_bar(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.x = 2.0;
        let menus = MENUS.map(|menu| {
            let id = ui.make_persistent_id(("main-menu", menu.label));
            let open = egui::Popup::is_id_open(ui.ctx(), id);
            let button = ui.add(
                quiet_button(menu.label)
                    .min_size(egui::vec2(0.0, theme::COMPACT_CONTROL_HEIGHT))
                    .selected(open)
                    .frame_when_inactive(open),
            );
            (menu, id, button, open)
        });
        let open = menus.iter().find(|(_, _, _, open)| *open);
        let clicked = menus.iter().find(|(_, _, button, _)| button.clicked());
        if let Some((_, id, _, true)) = clicked {
            egui::Popup::close_id(ui.ctx(), *id);
            ui.ctx().request_repaint();
            return;
        }
        let hovered = open.and_then(|_| menus.iter().find(|(_, _, button, _)| button.hovered()));
        let Some((menu, id, button, was_open)) = clicked.or(hovered).or(open) else {
            return;
        };
        if !was_open {
            if let Some((_, _, previous, _)) = open
                && previous.has_focus()
            {
                button.request_focus();
            }
            egui::Popup::open_id(ui.ctx(), *id);
            ui.ctx().request_repaint();
        }
        theme::menu(button).id(*id).open_memory(None).show(|ui| {
            self.menu_entries(ui, menu.entries);
        });
    }

    fn menu_entries(&mut self, ui: &mut egui::Ui, entries: &[Entry]) {
        let (visible, remaining) = menu_page(ui, entries);
        for (index, entry) in visible.iter().enumerate() {
            ui.push_id(index, |ui| match *entry {
                Entry::Submenu(label, entries) => {
                    icons::submenu(ui, submenu_icon(label), label, |ui| {
                        self.menu_entries(ui, entries);
                    });
                }
                Entry::Command(label, name) => {
                    let &(shortcut, action) = &commands()[name];
                    let actual_shortcut = self.keymap.shortcut_label(name, shortcut);
                    let button = icons::button(action_icon(name, action), label).style(|button| {
                        let button = button.shortcut_text(actual_shortcut);
                        if let WorkspaceAction::ViewAppearance(view) = action {
                            let selected = self.view_appearance_checked(view);
                            button
                                .selected(selected)
                                .frame_when_inactive(selected)
                                .frame(true)
                        } else {
                            button
                        }
                    });
                    let response = ui.add_enabled(self.action_enabled(action), button);
                    if let Some(reason) = self.action_unavailable_reason(action) {
                        response.clone().on_disabled_hover_text(reason);
                    }
                    if response.clicked() {
                        self.run_labeled_menu_command(name, shortcut, action, ui.ctx());
                        ui.close();
                    }
                }
                Entry::Separator => {
                    ui.separator();
                }
                Entry::LanguageServer => {
                    icons::submenu(ui, Icon::Code, "Language Server", |ui| {
                        let status = self.intelligence.menu_status(&self.editor);
                        self.intelligence.menu_contents(
                            ui,
                            &mut self.editor,
                            &self.project.root,
                            &status,
                            |name, default| self.keymap.shortcut_label(name, default),
                        );
                    });
                }
            });
        }
        if !remaining.is_empty() {
            ui.separator();
            icons::submenu(ui, Icon::More, "More Actions", |ui| {
                self.menu_entries(ui, remaining);
            });
        }
    }

    fn run_labeled_menu_command(
        &mut self,
        name: &str,
        shortcut: &str,
        action: WorkspaceAction,
        ctx: &egui::Context,
    ) {
        self.search.actions.record(name);
        self.record_view_menu_command(name, shortcut);
        self.run_action(action, ctx);
    }

    pub(super) fn menu_action_enabled(&self, action: Action) -> bool {
        match action {
            Action::SaveAs => {
                self.editor.active_path().is_some()
                    && !self.project_operation_pending()
                    && !self.formatting_before_upload()
            }
            Action::CopyPath | Action::CopyFileName | Action::GitBlame | Action::OpenRight => {
                self.editor.active_path().is_some()
            }
            Action::CopyProjectPath => self
                .editor
                .active_path()
                .is_some_and(|path| path.starts_with(&self.project.root)),
            Action::CopyGitPath => self
                .editor
                .active_path()
                .and_then(|path| self.git.repository_relative_path(path))
                .is_some(),
            Action::CloseProject => !self.project_operation_pending(),
            Action::Cargo => self.cargo_available(),
            Action::FormatCargo => self.language_tools.cargo_workspace().is_some(),
            Action::AttachProcess => !self.debugger.active(),
            Action::RunCoverage => self
                .index_for(crate::runner::RunKind::Test)
                .and_then(|index| self.project.configs.get(index))
                .is_some_and(crate::testing::supports_coverage),
            _ => true,
        }
    }

    pub(super) fn run_menu_action(&mut self, action: Action, ctx: &egui::Context) {
        use egui::{ViewportCommand as Viewport, ViewportId};
        match action {
            Action::SaveAs => self.editor.save_as(ctx),
            Action::GettingStarted => self.getting_started = true,
            Action::Shortcuts => self.search.show_shortcuts(),
            Action::OpenProjects => crate::app::show_projects(ctx),
            Action::CloseProject => ctx.send_viewport_cmd(Viewport::Close),
            Action::Quit => ctx.send_viewport_cmd_to(ViewportId::ROOT, Viewport::Close),
            Action::LocalHistory => self.history.open(self.editor.active_path()),
            Action::ProjectHistory => self.history.open(None),
            Action::ToggleFocusLayout => {
                let action = if self.focus_layout.is_some() {
                    WorkspaceAction::RestoreLayout
                } else {
                    WorkspaceAction::FocusLayout
                };
                self.run_action(action, ctx);
            }
            Action::OpenRight => {
                if let Some(path) = self.editor.active_path().map(std::path::Path::to_path_buf) {
                    let result = self.editor.open_right(&path, None);
                    self.record_error("Couldn’t open in right split", result);
                }
            }
            Action::FormatCargo => {
                if let Some(config) = self
                    .language_tools
                    .cargo_workspace()
                    .map(|cargo| cargo.format_config())
                {
                    self.start_cargo_task(&config, true);
                }
            }
            Action::AttachProcess => {
                self.show_dock(Dock::Debug);
                self.debugger.open_process_configuration();
            }
            Action::RunCoverage => {
                if let Some(config) = self
                    .index_for(crate::runner::RunKind::Test)
                    .and_then(|index| self.project.configs.get(index))
                    .cloned()
                {
                    self.start_test(config, crate::testing::TestMode::Coverage, &[]);
                }
            }
            Action::ConfigureTasks => self.open_task_configurations(),
            Action::FullScreen => {
                let current = ctx.input(|input| input.viewport().fullscreen == Some(true));
                ctx.send_viewport_cmd(Viewport::Fullscreen(!current));
            }
            Action::Minimize => ctx.send_viewport_cmd(Viewport::Minimized(true)),
            Action::Maximize => {
                let current = ctx.input(|input| input.viewport().maximized == Some(true));
                ctx.send_viewport_cmd(Viewport::Maximized(!current));
            }
            Action::CopyPath
            | Action::CopyFileName
            | Action::CopyProjectPath
            | Action::CopyGitPath => {
                if let Some(path) = self.editor.active_path() {
                    let text = match action {
                        Action::CopyFileName => path.file_name(),
                        Action::CopyProjectPath => path
                            .strip_prefix(&self.project.root)
                            .ok()
                            .map(std::path::Path::as_os_str),
                        Action::CopyGitPath => self
                            .git
                            .repository_relative_path(path)
                            .map(std::path::Path::as_os_str),
                        _ => Some(path.as_os_str()),
                    };
                    if let Some(text) = text {
                        ctx.copy_text(text.to_string_lossy().into_owned());
                        self.editor.focus();
                    }
                }
            }
            Action::GitRefresh => {
                self.git.refresh_views();
                self.show_dock(Dock::Git);
            }
            Action::GitLog => {
                self.git.show_log();
                self.show_dock(Dock::Git);
            }
            Action::GitBlame => {
                if let Some(path) = self.editor.active_path() {
                    self.git.show_blame(path);
                    self.show_dock(Dock::Git);
                }
            }
            Action::Hosting(action) => self.git.open_hosting(action, ctx),
            Action::GitPullRequests => {
                self.git.show_pull_requests();
                self.show_dock(Dock::Git);
            }
            Action::GitStashes => {
                self.git.show_stashes();
                self.show_dock(Dock::Git);
            }
            Action::Cargo => self.toggle_cargo(),
            Action::PythonInterpreter => self.open_python_dialog(),
        }
    }
}

fn menu_page<'a>(ui: &mut egui::Ui, entries: &'a [Entry]) -> (&'a [Entry], &'a [Entry]) {
    const SEPARATOR_HEIGHT: f32 = 6.0;
    let frame = egui::Frame::menu(ui.style()).total_margin().sum().y;
    let height = ui.ctx().content_rect().height() - MENU_HEIGHT - frame - 8.0;
    let min_row = ui.text_style_height(&egui::TextStyle::Button).max(16.0)
        + 2.0 * ui.spacing().button_padding.y.round();
    let spacing = ui.spacing().item_spacing.y;
    let preferred = ui.spacing().interact_size.y.max(min_row);
    let needed: f32 = entries
        .iter()
        .map(|entry| match entry {
            Entry::Separator => SEPARATOR_HEIGHT + spacing,
            _ => preferred + spacing,
        })
        .sum();
    if needed <= height {
        return (entries, &[]);
    }

    // Keep long menus accessible on short screens before adding More Actions.
    let row = preferred.min(theme::COMPACT_CONTROL_HEIGHT).max(min_row);
    ui.spacing_mut().interact_size.y = row;
    ui.spacing_mut().item_spacing.y = 0.0;
    let entry_height = |entry: &Entry| match entry {
        Entry::Separator => SEPARATOR_HEIGHT,
        _ => row,
    };
    if entries.iter().map(entry_height).sum::<f32>() <= height {
        return (entries, &[]);
    }
    let budget = height - row - SEPARATOR_HEIGHT;
    let mut used = 0.0;
    let count = entries
        .iter()
        .take_while(|entry| {
            used += entry_height(entry);
            used <= budget
        })
        .count()
        .max(1);
    let (visible, remaining) = entries.split_at(count);
    let visible = match visible {
        [rows @ .., Entry::Separator] => rows,
        rows => rows,
    };
    let remaining = match remaining {
        [Entry::Separator, rows @ ..] => rows,
        rows => rows,
    };
    (visible, remaining)
}

fn submenu_icon(label: &str) -> Option<Icon> {
    Some(match label {
        "New" => Icon::NewFile,
        "Recent Projects" | "Local History" | "Recent Files" => Icon::History,
        "File Properties" | "Manage IDE Settings" | "Appearance" => Icon::Configure,
        "Copy Path/Reference…" => Icon::Copy,
        "Find" | "Search" => Icon::Find,
        "Folding" => Icon::Collapse,
        "Code Completion" | "Generate…" => Icon::Code,
        "Tool Windows" | "Editor Tabs" => Icon::Split,
        "Branches" => Icon::Git,
        _ => return None,
    })
}

pub(super) fn action_icon(name: &str, action: WorkspaceAction) -> Option<Icon> {
    use crate::runner::RunKind;
    Some(match action {
        WorkspaceAction::Search(..) => Icon::Find,
        WorkspaceAction::GoToLine => Icon::Reveal,
        WorkspaceAction::NavigateBack => Icon::Back,
        WorkspaceAction::NavigateForward => Icon::Forward,
        WorkspaceAction::Save | WorkspaceAction::SaveAll => Icon::Save,
        WorkspaceAction::Split(_) | WorkspaceAction::Unsplit => Icon::Split,
        WorkspaceAction::CloseTab | WorkspaceAction::Menu(Action::CloseProject) => Icon::Close,
        WorkspaceAction::ToggleProject | WorkspaceAction::Menu(Action::OpenProjects) => {
            Icon::Project
        }
        WorkspaceAction::ToggleDock(Dock::Commit)
        | WorkspaceAction::Git(crate::git::ShortcutAction::Commit) => Icon::Commit,
        WorkspaceAction::Git(crate::git::ShortcutAction::Pull) => Icon::Pull,
        WorkspaceAction::Git(crate::git::ShortcutAction::Push) => Icon::Push,
        WorkspaceAction::Git(crate::git::ShortcutAction::Fetch) => Icon::Fetch,
        WorkspaceAction::ToggleDock(Dock::Git) => Icon::Git,
        WorkspaceAction::GitMenu(action) => action.icon(),
        WorkspaceAction::Menu(Action::GitBlame) => Icon::Edit,
        WorkspaceAction::Menu(Action::GitStashes) => Icon::Save,
        WorkspaceAction::Menu(Action::GitPullRequests) => Icon::Merge,
        WorkspaceAction::ToggleDock(Dock::Terminal) => Icon::Terminal,
        WorkspaceAction::ToggleDock(Dock::Find) => Icon::Find,
        WorkspaceAction::RefreshProject
        | WorkspaceAction::RestartConfiguration
        | WorkspaceAction::Menu(Action::GitRefresh) => Icon::Refresh,
        WorkspaceAction::Run(RunKind::Build) => Icon::Build,
        WorkspaceAction::Run(RunKind::Test) | WorkspaceAction::Menu(Action::RunCoverage) => {
            Icon::Test
        }
        WorkspaceAction::Run(RunKind::Run) | WorkspaceAction::RunSelected => Icon::Run,
        WorkspaceAction::Debug
        | WorkspaceAction::DebugTarget
        | WorkspaceAction::Debugger(_)
        | WorkspaceAction::Breakpoint => Icon::Debug,
        WorkspaceAction::Stop => Icon::Stop,
        WorkspaceAction::Code(action) => action.icon(),
        WorkspaceAction::EditorTheme
        | WorkspaceAction::EditorFont
        | WorkspaceAction::Menu(Action::ConfigureTasks) => Icon::Configure,
        WorkspaceAction::Menu(Action::LocalHistory | Action::ProjectHistory | Action::GitLog) => {
            Icon::History
        }
        _ => match name {
            "Undo" => Icon::Undo,
            "Redo" => Icon::Redo,
            "Cut" => Icon::Cut,
            "Copy"
            | "Copy as Rich Text"
            | "Copy Reference"
            | "Copy Absolute Path"
            | "Copy Project-Relative Path"
            | "Copy Repository-Relative Path"
            | "Copy File Name" => Icon::Copy,
            "Paste" | "Paste as Plain Text" | "Paste from History…" => Icon::Paste,
            "Select All Text" | "Expand Selection" | "Shrink Selection" => Icon::Select,
            "New File Here…"
            | "New Stylesheet…"
            | "New Scratch File…"
            | "New File from Template…" => Icon::NewFile,
            "New Project…" | "New Folder Here…" | "New Project Entry…" => Icon::NewFolder,
            "Close All Projects" | "Close Other Projects" | "Quit" => Icon::Close,
            "Project Settings…" | "Settings for New Projects…" | "Keymap…" => Icon::Configure,
            "Rename…" | "Rename File…" => Icon::Edit,
            "Delete Line" | "Move to Trash…" => Icon::Trash,
            "Open Terminal Here" => Icon::Terminal,
            "Find…" | "Find Next" | "Find Previous" | "Replace…" => Icon::Find,
            "About Sill" | "Help" => Icon::Help,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{artwork::ArtworkCache, project::Project};
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
    use std::{fs, io};

    #[test]
    fn catalog_commands_resolve_and_menus_have_no_empty_groups() {
        fn check(entries: &[Entry], path: &str) {
            let mut separator = true;
            for entry in entries {
                match entry {
                    Entry::Command(_, name) => {
                        assert!(commands().contains_key(name), "Missing {path} → {name}");
                    }
                    Entry::Submenu(label, children) => {
                        check(children, &format!("{path} → {label}"))
                    }
                    Entry::Separator => assert!(!separator, "Empty group in {path}"),
                    Entry::LanguageServer => {}
                }
                separator = matches!(entry, Entry::Separator);
            }
            assert!(!separator, "Empty or trailing group in {path}");
        }
        for menu in MENUS {
            check(menu.entries, menu.label);
        }
    }

    #[test]
    fn workspace_menu_fits_minimum_width_and_undoes_an_edit() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let path = project.path().join("notes.txt");
        fs::write(&path, "original")?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        workspace.editor.restore_revision(
            &workspace.project.root,
            &path.canonicalize()?,
            "edited".into(),
        )?;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::apply_style(&ctx);
        let mut artwork = ArtworkCache::default();
        let size = vec2(710.0, 450.0);
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            )
        };
        let click = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };

        let initial = frame(vec![]);
        let nodes = initial.platform_output.accesskit_update.unwrap().nodes;
        for menu in MENUS {
            let bounds = nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(menu.label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap_or_else(|| panic!("Missing {} menu", menu.label));
            assert!(bounds.x1 <= f64::from(size.x), "{} is clipped", menu.label);
        }
        let bounds = nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Edit"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap();
        let edit = Pos2::new(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );

        frame(vec![Event::PointerMoved(edit), click(edit, true)]);
        frame(vec![click(edit, false)]);
        let opened = frame(vec![]);
        let nodes = opened.platform_output.accesskit_update.unwrap().nodes;
        let undo_bounds = |nodes: &[(egui::accesskit::NodeId, egui::accesskit::Node)]| {
            nodes
                .iter()
                .find_map(|(_, node)| {
                    (!node.is_disabled()
                        && node.label().is_some_and(|label| label.starts_with("Undo ")))
                    .then(|| node.bounds())
                    .flatten()
                })
                .expect("Undo menu item")
        };
        let original_undo = undo_bounds(&nodes);
        assert!(nodes.iter().any(|(_, node)| {
            node.label().is_some_and(|label| {
                label.starts_with("Copy as Rich Text") && !label.contains("Placeholder")
            })
        }));
        let undo = Pos2::new(
            ((original_undo.x0 + original_undo.x1) / 2.0) as f32,
            ((original_undo.y0 + original_undo.y1) / 2.0) as f32,
        );
        let scrolled = frame(vec![
            Event::PointerMoved(undo),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -180.0),
                modifiers: Modifiers::NONE,
            },
        ]);
        assert_eq!(
            undo_bounds(&scrolled.platform_output.accesskit_update.unwrap().nodes).y0,
            original_undo.y0,
        );
        let more = MenuHarness::position(&frame(vec![]), "More Actions").expect("overflow submenu");
        assert!(more.y < size.y);
        frame(vec![Event::PointerMoved(more)]);
        let overflow = frame(vec![]);
        assert!(
            overflow
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| {
                    node.label()
                        .is_some_and(|label| label.starts_with("Sort Lines"))
                        && node
                            .bounds()
                            .is_some_and(|bounds| bounds.y1 <= f64::from(size.y))
                })
        );
        frame(vec![Event::PointerMoved(undo), click(undo, true)]);
        frame(vec![click(undo, false)]);
        frame(vec![]);
        assert_eq!(workspace.editor.active_document().unwrap().text, "original");
        Ok(())
    }

    struct MenuHarness {
        ctx: egui::Context,
        artwork: ArtworkCache,
        screen_size: egui::Vec2,
    }

    // A Git refresh can spawn several processes on hosted Windows desktops.
    const WORKER_TIMEOUT: std::time::Duration =
        std::time::Duration::from_secs(if cfg!(windows) { 45 } else { 8 });

    impl MenuHarness {
        fn new() -> Self {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            theme::apply_style(&ctx);
            Self {
                ctx,
                artwork: ArtworkCache::default(),
                screen_size: vec2(1000.0, 1000.0),
            }
        }

        fn render(&mut self, workspace: &mut Workspace, events: Vec<Event>) -> egui::FullOutput {
            self.render_with_modifiers(workspace, events, Modifiers::NONE)
        }

        fn render_with_modifiers(
            &mut self,
            workspace: &mut Workspace,
            events: Vec<Event>,
            modifiers: Modifiers,
        ) -> egui::FullOutput {
            self.ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen_size)),
                    events,
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut self.artwork);
                },
            )
        }

        fn position(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
            output
                .platform_output
                .accesskit_update
                .as_ref()?
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    if node.is_disabled()
                        || node
                            .label()
                            .map(|label| label.trim_end_matches(" ⏵").trim())
                            != Some(label)
                    {
                        return None;
                    }
                    let rect = node.bounds()?;
                    Some(Pos2::new(
                        ((rect.x0 + rect.x1) * 0.5) as f32,
                        ((rect.y0 + rect.y1) * 0.5) as f32,
                    ))
                })
        }

        fn click(&mut self, workspace: &mut Workspace, label: &str) {
            let frame = self.render(workspace, vec![]);
            let pos = Self::position(&frame, label).unwrap_or_else(|| {
                let labels = frame
                    .platform_output
                    .accesskit_update
                    .as_ref()
                    .into_iter()
                    .flat_map(|update| update.nodes.iter())
                    .filter_map(|(_, node)| node.label())
                    .collect::<Vec<_>>();
                panic!("Missing enabled control {label}. Rendered controls {labels:?}");
            });
            self.click_at(workspace, pos);
        }

        fn click_at(&mut self, workspace: &mut Workspace, pos: Pos2) {
            self.pointer_click(workspace, pos, PointerButton::Primary, Modifiers::NONE);
        }

        fn pointer_click(
            &mut self,
            workspace: &mut Workspace,
            pos: Pos2,
            button: PointerButton,
            modifiers: Modifiers,
        ) {
            self.render(workspace, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.render_with_modifiers(
                    workspace,
                    vec![Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers,
                    }],
                    modifiers,
                );
            }
        }

        fn activate(&mut self, workspace: &mut Workspace, label: &str) {
            let frame = self.render(workspace, vec![]);
            let node = frame
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find_map(|(id, node)| {
                    (!node.is_disabled()
                        && node
                            .label()
                            .map(|label| label.trim_end_matches(" ⏵").trim())
                            == Some(label))
                    .then_some(*id)
                })
                .unwrap_or_else(|| panic!("Missing enabled control {label}"));
            self.render(
                workspace,
                vec![Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Click,
                        target: node,
                        data: None,
                    },
                )],
            );
        }

        fn wait_for_open(&mut self, workspace: &mut Workspace) {
            let start = std::time::Instant::now();
            while workspace.editor.opening_file() {
                assert!(start.elapsed().as_secs() < 5);
                self.render(workspace, vec![]);
            }
        }

        fn wait_for(&mut self, workspace: &mut Workspace, label: &str) {
            let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
            loop {
                let frame = self.render(workspace, vec![]);
                if Self::position(&frame, label).is_some() {
                    return;
                }
                if std::time::Instant::now() >= deadline {
                    let labels = frame
                        .platform_output
                        .accesskit_update
                        .as_ref()
                        .into_iter()
                        .flat_map(|update| update.nodes.iter())
                        .filter_map(|(_, node)| node.label())
                        .collect::<Vec<_>>();
                    panic!("Missing enabled control {label}. Rendered controls {labels:?}");
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dragging_the_searchable_path_moves_the_window_without_opening_search() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut ui = MenuHarness::new();
        ui.screen_size = vec2(710.0, 450.0);
        let frame = ui.render(&mut workspace, vec![]);
        let start = MenuHarness::position(&frame, "Search Everywhere").expect("toolbar search");
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        ui.render(
            &mut workspace,
            vec![Event::PointerMoved(start), press(start, true)],
        );
        let end = start + vec2(18.0, 0.0);
        let drag = ui.render(&mut workspace, vec![Event::PointerMoved(end)]);
        assert!(drag.viewport_output.values().any(|viewport| {
            viewport
                .commands
                .contains(&egui::ViewportCommand::StartDrag)
        }));
        ui.render(&mut workspace, vec![press(end, false)]);
        assert!(!workspace.search.open);
        Ok(())
    }

    #[test]
    fn project_delete_shortcuts_review_the_clicked_file_and_leave_search_alone() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let target = root.join("target.txt");
        let active = root.join("active.txt");
        fs::write(&target, "saved")?;
        fs::write(&active, "editing")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&active)?;
        let mut ui = MenuHarness::new();
        let keystroke = |key, modifiers| {
            [true, false]
                .map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .to_vec()
        };
        let shortcuts = [
            (egui::Key::Delete, Modifiers::NONE),
            #[cfg(target_os = "macos")]
            (egui::Key::Backspace, Modifiers::NONE),
            #[cfg(target_os = "macos")]
            (
                egui::Key::Backspace,
                Modifiers::MAC_CMD | Modifiers::COMMAND,
            ),
        ];
        for (delete, modifiers) in shortcuts {
            ui.click(&mut workspace, "target.txt");
            ui.render_with_modifiers(&mut workspace, keystroke(delete, modifiers), modifiers);
            let frame = ui.render(&mut workspace, vec![]);
            assert!(
                MenuHarness::position(&frame, "Move to Trash").is_some(),
                "{modifiers:?} {delete:?}"
            );
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            assert!(
                nodes
                    .iter()
                    .any(|(_, node)| node.value() == target.to_str())
            );
            assert_eq!(fs::read_to_string(&target)?, "saved");
            ui.click(&mut workspace, "Cancel");
            assert!(!workspace.project_tools.modal_open());
        }
        ui.click(&mut workspace, "target.txt");
        ui.render(&mut workspace, vec![Event::Text("tar".into())]);
        ui.render(
            &mut workspace,
            keystroke(egui::Key::Delete, Modifiers::NONE),
        );
        assert!(!workspace.project_tools.modal_open());
        assert_eq!(workspace.editor.active_document().unwrap().text, "editing");
        assert_eq!(fs::read_to_string(target)?, "saved");
        Ok(())
    }

    #[test]
    fn typing_in_project_opens_search_and_escape_returns_to_the_tree() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let path = root.join("notes.txt");
        fs::write(&path, "unchanged")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&path)?;
        let mut ui = MenuHarness::new();
        ui.render(&mut workspace, vec![]);
        workspace.tree.focus_tree();
        ui.render(&mut workspace, vec![]);
        let frame = ui.render(&mut workspace, vec![Event::Text("ño".to_owned())]);
        let query = |frame: egui::FullOutput| {
            frame
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find_map(|(_, node)| {
                    (node.role() == egui::accesskit::Role::TextInput
                        && node.label() == Some("Find file by name"))
                    .then(|| node.value().unwrap_or_default().to_owned())
                })
        };
        assert_eq!(query(frame).as_deref(), Some("ño"));
        ui.render(
            &mut workspace,
            vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(query(ui.render(&mut workspace, vec![])), None);
        assert!(workspace.tree.has_focus());
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "unchanged"
        );
        Ok(())
    }

    #[test]
    fn tool_windows_restore_their_own_heights_and_return_focus() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let path = project.path().join("notes.txt");
        fs::write(&path, "unchanged")?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        workspace.editor.open(&path)?;
        let mut ui = MenuHarness::new();
        ui.render(&mut workspace, vec![]);
        ui.click(&mut workspace, "Problems");
        assert!(workspace.dock == Some(Dock::Code));
        workspace.resize_dock_to = Some(280.0);
        ui.render(&mut workspace, vec![]);
        assert_eq!(workspace.dock_height, Some(280.0));
        ui.click(&mut workspace, "Maximize Tool Window");
        ui.render(&mut workspace, vec![]);
        assert!(workspace.window_menu.dock_maximized);
        ui.click(&mut workspace, "Restore Tool Window");
        ui.render(&mut workspace, vec![]);
        assert_eq!(workspace.dock_height, Some(280.0));
        workspace.show_dock(Dock::Output);
        workspace.resize_dock_to = Some(365.0);
        ui.render(&mut workspace, vec![]);
        assert_eq!(workspace.dock_height, Some(365.0));
        ui.click(&mut workspace, "Problems");
        ui.render(&mut workspace, vec![]);
        assert_eq!(workspace.dock_height, Some(280.0));
        ui.click(&mut workspace, "Hide tool window (Shift+Esc)");
        ui.render(&mut workspace, vec![]);
        assert!(workspace.editor.active_document().unwrap().focused);
        Ok(())
    }

    #[test]
    fn searchable_path_retains_navigation_and_returns_to_the_editor() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        fs::write(&first, "First")?;
        fs::write(&second, "Second")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&first)?;
        workspace.editor.open(&second)?;
        let mut ui = MenuHarness::new();
        let initial = ui.render(&mut workspace, vec![]);
        let path = MenuHarness::position(&initial, "Search Everywhere").expect("toolbar search");
        assert!((path.x - ui.screen_size.x / 2.0).abs() < 1.0);
        let back = MenuHarness::position(&initial, "Back").expect("tab history");
        assert!(back.y > path.y);
        ui.click(&mut workspace, "Back");
        assert_eq!(workspace.editor.active_path(), Some(first.as_path()));
        ui.click(&mut workspace, "Forward");
        assert_eq!(workspace.editor.active_path(), Some(second.as_path()));
        ui.pointer_click(
            &mut workspace,
            path,
            PointerButton::Secondary,
            Modifiers::NONE,
        );
        ui.click(&mut workspace, "Copy Relative Path");
        assert!(!workspace.search.open);

        ui.screen_size = vec2(710.0, 450.0);
        ui.click(&mut workspace, "Search Everywhere");
        ui.wait_for(&mut workspace, "Files, symbols, and actions");
        let frame = ui.render(&mut workspace, vec![]);
        let query = MenuHarness::position(&frame, "Files, symbols, and actions").unwrap();
        assert!(query.y < theme::TOOLBAR_HEIGHT, "{query:?}");
        ui.render(&mut workspace, vec![Event::Text("first.txt".to_owned())]);
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        ui.render(&mut workspace, vec![key(egui::Key::Escape)]);
        assert!(!workspace.search.open);
        ui.render(&mut workspace, vec![]);
        ui.render(&mut workspace, vec![]);
        assert!(workspace.editor.active_document().unwrap().focused);
        assert_eq!(workspace.editor.active_document().unwrap().text, "Second");
        ui.click(&mut workspace, "Split Right");
        assert!(workspace.editor.is_split());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_configurations_have_independent_output_restart_and_stop() -> io::Result<()> {
        use crate::runner::{RunConfig, RunKind, TaskState};
        use std::time::{Duration, Instant};

        for workflow in [false, true] {
            let directory = tempfile::tempdir()?;
            let root = directory.path();
            let mut project = Project::open(root)?;
            project.configs = [
                (
                    "Server",
                    "printf '%s\\n' \"$$\" >> launches; exec /bin/sleep 30",
                ),
                ("Worker", "echo worker-output; exec /bin/sleep 30"),
                ("Prepare", "echo prepared >> prerequisites"),
            ]
            .into_iter()
            .map(|(name, script)| RunConfig {
                name: name.into(),
                kind: RunKind::Run,
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                cwd: Default::default(),
                env: Default::default(),
                env_files: Vec::new(),
                inherit_env: false,
            })
            .collect();
            if workflow {
                project.workflows.insert(
                    "Server".into(),
                    crate::project::LaunchSteps {
                        before: vec!["Prepare".into()],
                        parallel: Vec::new(),
                    },
                );
            }
            let mut workspace = Workspace::new(project);
            let mut ui = MenuHarness::new();
            ui.activate(&mut workspace, "Start selected configuration (Shift+F10)");
            let wait_for_launches = |workspace: &mut Workspace, ui: &mut MenuHarness, count| {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    ui.render(workspace, vec![]);
                    let launches = fs::read_to_string(root.join("launches")).unwrap_or_default();
                    if launches.lines().count() == count {
                        break launches;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "Expected {count} launches, got {launches:?}"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            let first = wait_for_launches(&mut workspace, &mut ui, 1);
            ui.wait_for(&mut workspace, "Restart running configuration");
            workspace.selected_config = 1;
            ui.activate(&mut workspace, "Start selected configuration (Shift+F10)");
            let worker = workspace.runs.find("Worker").unwrap().id;
            assert_eq!(
                workspace.runs.find("Server").unwrap().state(),
                TaskState::Running
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            while workspace
                .runs
                .get(worker)
                .unwrap()
                .runner()
                .unwrap()
                .output()
                .is_empty()
            {
                assert!(Instant::now() < deadline);
                ui.render(&mut workspace, vec![]);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                workspace
                    .console_runner(workspace.viewed_output())
                    .unwrap()
                    .output(),
                "worker-output\n"
            );

            let frame = ui.render(&mut workspace, vec![]);
            let picker = frame
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .filter(|(_, node)| {
                    node.role() == egui::accesskit::Role::ComboBox && node.value() == Some("Worker")
                })
                .filter_map(|(_, node)| node.bounds())
                .max_by(|a, b| a.y0.total_cmp(&b.y0))
                .expect("run output picker");
            ui.click_at(
                &mut workspace,
                Pos2::new(
                    ((picker.x0 + picker.x1) / 2.0) as f32,
                    ((picker.y0 + picker.y1) / 2.0) as f32,
                ),
            );
            ui.activate(&mut workspace, "Server");
            assert!(workspace.runs.selected == Some(workspace.runs.find("Server").unwrap().id));
            if workflow {
                ui.click(&mut workspace, "Run");
                ui.activate(&mut workspace, "Restart Running Configuration");
            } else {
                ui.activate(&mut workspace, "Restart");
            }
            assert_eq!(
                workspace.runs.find("Server").unwrap().state(),
                TaskState::Stopping
            );
            let launches = wait_for_launches(&mut workspace, &mut ui, 2);
            assert_ne!(launches.lines().nth(1), first.lines().next());
            assert_eq!(
                workspace.runs.find("Server").unwrap().state(),
                TaskState::Running
            );
            assert_eq!(workspace.selected_config, 1);
            assert_eq!(
                workspace.runs.get(worker).unwrap().state(),
                TaskState::Running
            );
            assert_eq!(
                workspace
                    .runs
                    .get(worker)
                    .unwrap()
                    .runner()
                    .unwrap()
                    .output(),
                "worker-output\n"
            );
            if workflow {
                assert_eq!(
                    fs::read_to_string(root.join("prerequisites"))?,
                    "prepared\nprepared\n"
                );
            }
            ui.activate(&mut workspace, "Stop selected task");
            assert_eq!(
                workspace.runs.get(worker).unwrap().state(),
                TaskState::Stopping
            );
            assert_eq!(
                workspace.runs.find("Server").unwrap().state(),
                TaskState::Running
            );
            ui.wait_for(&mut workspace, "Close Output");
            ui.activate(&mut workspace, "Close Output");
            assert!(workspace.runs.get(worker).is_none());
            assert_eq!(
                workspace.runs.find("Server").unwrap().state(),
                TaskState::Running
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires SILL_PYTEST_PYTHON with pytest installed"]
    fn real_pytest_reruns_on_save_without_reopening_the_dock() -> io::Result<()> {
        use crate::testing::TestStatus;
        use std::time::{Duration, Instant};
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("test_watch.py");
        fs::write(&path, "def test_value():\n    assert False\n")?;
        let mut project = Project::open(&root)?;
        project.configs = vec![serde_json::from_value(serde_json::json!({
            "name":"Test watch",
            "kind":"test",
            "program":std::env::var("SILL_PYTEST_PYTHON").unwrap(),
            "args":["-m","pytest","-q"],
        }))?];
        let mut workspace = Workspace::new(project);
        workspace.editor.open(&path)?;
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "More Task Actions");
        ui.click(&mut workspace, "Run Tests");
        let wait_for_report = |ui: &mut MenuHarness, workspace: &mut Workspace, count: usize| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while workspace.feedback.history.len() < count {
                assert!(
                    Instant::now() < deadline,
                    "Missing report {count}. {:?}",
                    workspace.error
                );
                ui.render(workspace, vec![]);
                std::thread::sleep(Duration::from_millis(10));
            }
            workspace.tests.report.as_ref().unwrap().1.cases[0].status
        };
        assert_eq!(
            wait_for_report(&mut ui, &mut workspace, 1),
            TestStatus::Failed
        );
        ui.click(&mut workspace, "Rerun on save");
        assert!(workspace.feedback.enabled);
        workspace.dock = None;
        let revision = workspace.editor.active_document().unwrap().revision;
        workspace.editor.stage_formatted_text(
            &path,
            revision,
            "def test_value():\n    assert True\n".into(),
        )?;
        workspace.save_with_tools(&ui.ctx, false)?;
        assert!(workspace.editor.autosaving());
        assert_eq!(
            wait_for_report(&mut ui, &mut workspace, 2),
            TestStatus::Passed
        );
        assert!(workspace.dock.is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn failed_console_test_can_be_rerun_from_its_output() -> io::Result<()> {
        use crate::runner::{RunConfig, RunKind};

        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let mut project = Project::open(root)?;
        project.configs = vec![RunConfig {
            name: "Console Tests".into(),
            kind: RunKind::Test,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "echo launch >> launches; echo failing; exit 1".into(),
            ],
            cwd: Default::default(),
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: false,
        }];
        let mut workspace = Workspace::new(project);
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "More Task Actions");
        ui.click(&mut workspace, "Run Tests");
        ui.wait_for(&mut workspace, "Rerun Console Tests");
        assert!(workspace.tests.view.pane() == crate::test_results_view::TestPane::Output);
        assert!(workspace.tests.report.is_none());
        ui.activate(&mut workspace, "Rerun Console Tests");
        ui.wait_for(&mut workspace, "Rerun Console Tests");
        assert_eq!(
            fs::read_to_string(root.join("launches"))?,
            "launch\nlaunch\n"
        );
        Ok(())
    }

    #[test]
    fn edit_configurations_saves_ordered_environment_files_and_runs_task() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path();
        fs::create_dir(root.join(".sill"))?;
        fs::create_dir(root.join("work"))?;
        fs::write(root.join(".env"), "SILL_TASK_TEST=base\n")?;
        fs::write(root.join(".env.local"), "SILL_TASK_TEST=override\n")?;
        let (program, args) = if cfg!(windows) {
            ("cmd.exe", vec!["/D", "/C", "echo", "%SILL_TASK_TEST%"])
        } else {
            ("/bin/sh", vec!["-c", r#"printf '%s' "$SILL_TASK_TEST""#])
        };
        fs::write(
            root.join(".sill/configurations.json"),
            serde_json::to_vec(&serde_json::json!([{
                "name":"Environment fixture","kind":"run","program":program,
                "cwd":"work","args":args
            }]))?,
        )?;
        let mut workspace = Workspace::new(Project::open(root)?);
        let mut ui = MenuHarness::new();
        ui.render(&mut workspace, vec![]);
        ui.click(&mut workspace, "Run");
        ui.click(&mut workspace, "Edit Configurations…");
        for path in [".env", ".env.local"] {
            ui.activate(&mut workspace, "Add file path");
            ui.render(&mut workspace, vec![Event::Text(path.to_owned())]);
        }
        ui.activate(&mut workspace, "Include parent environment variables");
        ui.activate(&mut workspace, "Save");
        assert!(workspace.configuration.is_none());
        let project = Project::open(root)?;
        assert_eq!(
            project.configs[0].env_files,
            [std::path::PathBuf::from(".env"), ".env.local".into()]
        );
        assert!(!project.configs[0].inherit_env);

        ui.activate(&mut workspace, "Start selected configuration (Shift+F10)");
        let target = workspace.viewed_output();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while workspace.console_runner(target).unwrap().is_running()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
            ui.render(&mut workspace, vec![]);
        }
        let task = workspace.console_runner(target).unwrap();
        assert_eq!(task.state(), crate::runner::TaskState::Succeeded);
        assert_eq!(task.output().trim_end(), "override");
        Ok(())
    }

    #[test]
    fn duplicate_configuration_copies_draft_settings_and_only_persists_on_save() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path();
        fs::create_dir(root.join(".sill"))?;
        let path = root.join(".sill/configurations.json");
        let original = r#"[
            {
                "name":"Launch web","kind":"run","program":"node","cwd":"web",
                "args":["server.js","--port=8000"],"env":{"MODE":"dev"},
                "env_files":[".env",".env.local"],"inherit_env":false,
                "steps":{"before":["Prepare"],"parallel":["Watch assets"]}
            },
            {"name":"Launch web copy","kind":"run","program":"node"},
            {"name":"Prepare","kind":"build","program":"cargo"},
            {"name":"Watch assets","kind":"run","program":"npm"}
        ]"#;
        fs::write(&path, original)?;
        let mut workspace = Workspace::new(Project::open(root)?);
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Run");
        ui.click(&mut workspace, "Edit Configurations…");
        ui.click(&mut workspace, "Duplicate");
        let dialog = workspace.configuration.as_ref().unwrap();
        assert_eq!(
            dialog.items[dialog.selected.unwrap()].name,
            "Launch web copy 2"
        );
        ui.click(&mut workspace, "Add");
        ui.click(&mut workspace, "Test configuration");
        let dialog = workspace.configuration.as_ref().unwrap();
        assert_eq!(
            dialog.items[dialog.selected.unwrap()].kind,
            crate::runner::RunKind::Test
        );
        ui.click(&mut workspace, "Remove");
        let dialog = workspace.configuration.as_ref().unwrap();
        assert_eq!(
            dialog.items[dialog.selected.unwrap()].name,
            "Launch web copy 2"
        );
        ui.click(&mut workspace, "Cancel");
        assert_eq!(fs::read_to_string(&path)?, original);

        ui.screen_size = vec2(610.0, 490.0);
        ui.click(&mut workspace, "Run");
        ui.click(&mut workspace, "Edit Configurations…");
        ui.render_with_modifiers(
            &mut workspace,
            vec![Event::Key {
                key: egui::Key::D,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }],
            Modifiers::COMMAND,
        );
        ui.render(&mut workspace, vec![Event::Text("Launch staging".into())]);
        ui.click(&mut workspace, "Save");
        assert!(workspace.configuration.is_none());
        let saved = Project::open(root)?;
        let mut expected = saved.configs[0].clone();
        expected.name = "Launch staging".into();
        assert_eq!(saved.configs.last(), Some(&expected));
        assert_eq!(
            saved.workflows.get("Launch staging"),
            saved.workflows.get("Launch web"),
        );
        assert_eq!(workspace.selected_config, saved.configs.len() - 1);
        Ok(())
    }

    #[test]
    fn quick_open_large_log_pages_and_returns_to_the_dirty_tab() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let file = root.join("source.txt");
        fs::write(&file, "base")?;
        fs::write(root.join("large.log"), "log entry\n".repeat(240_000))?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&file)?;
        workspace
            .editor
            .stage_changes(&root, vec![file.clone()], |_, _| Ok("working".into()))?;
        let mut ui = MenuHarness::new();
        ui.screen_size = vec2(760., 500.);
        workspace
            .search
            .show(crate::search::Scope::Files, false, None);
        ui.render(&mut workspace, vec![]);
        ui.render(&mut workspace, vec![Event::Text("large.log".into())]);
        ui.wait_for(&mut workspace, "large.log, large.log");
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        ui.render(&mut workspace, vec![key(egui::Key::Enter)]);
        ui.wait_for(&mut workspace, "Next page");
        assert!(workspace.editor.viewing_large_file());
        ui.click(&mut workspace, "Next page");
        ui.wait_for(&mut workspace, "Previous page");
        ui.click(&mut workspace, "Follow Tail");
        let started = std::time::Instant::now();
        while MenuHarness::position(&ui.render(&mut workspace, vec![]), "Next page").is_some() {
            assert!(started.elapsed().as_secs() < 5);
        }
        ui.render(&mut workspace, vec![key(egui::Key::Escape)]);
        assert!(!workspace.editor.viewing_large_file());
        assert_eq!(workspace.editor.documents().len(), 1);
        assert_eq!(workspace.editor.active_document().unwrap().text, "working");
        assert_eq!(workspace.editor.dirty_paths(), vec![file]);
        Ok(())
    }

    #[test]
    fn inline_file_entry_recovers_from_a_collision_and_renames() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let root = workspace.project.root.clone();
        let original = root.join("sample");
        fs::write(&original, "keep")?;
        let mut ui = MenuHarness::new();
        ui.render(&mut workspace, vec![]);
        ui.click(&mut workspace, "Create a file or folder");
        ui.click(&mut workspace, "New file…");
        ui.render(&mut workspace, vec![]);
        ui.render(&mut workspace, vec![Event::Text("sample".into())]);
        ui.click(&mut workspace, "Create");
        let wait = |workspace: &mut Workspace, ui: &mut MenuHarness| {
            let start = std::time::Instant::now();
            while workspace.project_tools.busy() {
                assert!(start.elapsed().as_secs() < 5);
                ui.render(workspace, vec![]);
            }
            ui.render(workspace, vec![]);
        };
        wait(&mut workspace, &mut ui);
        assert!(workspace.new_entry.as_ref().unwrap().error.is_some());
        assert_eq!(fs::read_to_string(&original)?, "keep");
        ui.render(&mut workspace, vec![Event::Text(".txt".into())]);
        ui.click(&mut workspace, "Create");
        wait(&mut workspace, &mut ui);
        ui.wait_for_open(&mut workspace);
        let path = root.join("sample.txt");
        assert_eq!(workspace.editor.active_path(), Some(path.as_path()));
        workspace.manage_project_entry(
            path.clone(),
            crate::project::EntryOperation::Rename,
            &ui.ctx,
        );
        ui.render(&mut workspace, vec![]);
        ui.render(&mut workspace, vec![Event::Text(".bak".into())]);
        ui.click(&mut workspace, "Rename");
        wait(&mut workspace, &mut ui);
        assert!(!path.exists());
        assert!(root.join("sample.txt.bak").exists());
        assert_eq!(fs::read_to_string(&original)?, "keep");
        Ok(())
    }

    #[test]
    fn replace_review_switches_layout_and_toggles_a_single_match() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        fs::create_dir(root.join("src"))?;
        let first = root.join("src/a.txt");
        let second = root.join("src/b.txt");
        fs::write(&first, "cat cat")?;
        fs::write(&second, "cat")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        let mut ui = MenuHarness::new();
        ui.screen_size = vec2(760., 500.);
        workspace
            .search
            .show(crate::search::Scope::Text, true, Some("cat"));
        ui.wait_for(&mut workspace, "Review 3 matches…");
        ui.click(&mut workspace, "Replace with");
        ui.render(&mut workspace, vec![Event::Text("dog".into())]);
        ui.wait_for(&mut workspace, "Review 3 matches…");
        ui.click(&mut workspace, "Review 3 matches…");
        ui.wait_for(&mut workspace, "Change 1");
        ui.click(&mut workspace, "Side by side");
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        ui.render(&mut workspace, vec![key(egui::Key::F7, Modifiers::NONE)]);
        ui.render_with_modifiers(
            &mut workspace,
            vec![key(egui::Key::Enter, Modifiers::ALT)],
            Modifiers::ALT,
        );
        ui.wait_for(&mut workspace, "1/2  a.txt");
        ui.click(
            &mut workspace,
            &format!(
                "Include {}",
                std::path::Path::new("src").join("b.txt").display()
            ),
        );
        ui.click(&mut workspace, "Apply Replacements");
        let start = std::time::Instant::now();
        while workspace.editor.documents().is_empty() {
            assert!(start.elapsed().as_secs() < 5);
            ui.render(&mut workspace, vec![]);
        }
        assert_eq!(workspace.editor.code_source(&first)?, "dog cat");
        assert_eq!(workspace.editor.documents().len(), 1);
        assert_eq!(fs::read_to_string(first)?, "cat cat");
        assert_eq!(fs::read_to_string(second)?, "cat");
        Ok(())
    }

    #[test]
    fn shortcut_reference_filters_favorites_and_runs_the_selected_action() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut ui = MenuHarness::new();
        ui.render(&mut workspace, vec![]);
        ui.click(&mut workspace, "Help");
        ui.click(&mut workspace, "Keyboard Shortcuts…");
        ui.wait_for(&mut workspace, "Shortcuts");
        ui.render(&mut workspace, vec![Event::Text("Ctrl+P".into())]);
        ui.wait_for(&mut workspace, "Quick Open…, Cmd/Ctrl+P");
        ui.click(&mut workspace, "Add favorite");
        ui.click(&mut workspace, "Favorites");
        ui.wait_for(&mut workspace, "★ Quick Open…, Cmd/Ctrl+P");
        ui.click(&mut workspace, "★ Quick Open…, Cmd/Ctrl+P");
        ui.wait_for(&mut workspace, "File name or path");
        Ok(())
    }

    #[test]
    fn project_recommendations_have_runnable_catalog_entries() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        for file in ["Cargo.toml", "package.json", "nuxt.config.ts", "main.py"] {
            fs::write(folder.path().join(file), "")?;
        }
        let project = Project::open(folder.path())?;
        for name in [
            "Toggle Cargo",
            "Show npm Tasks",
            "Python Interpreter…",
            "Go to Route or Endpoint…",
        ] {
            assert!(
                project
                    .recommendations
                    .iter()
                    .any(|(label, _)| *label == name)
            );
            assert!(commands().contains_key(name));
        }
        Ok(())
    }

    #[test]
    fn help_opens_project_health_and_inspections() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut ui = MenuHarness::new();
        ui.render(&mut workspace, vec![]);
        ui.click(&mut workspace, "Help");
        ui.click(&mut workspace, "Getting Started");
        assert!(workspace.getting_started);
        ui.click(&mut workspace, "Project Health");
        assert!(!workspace.getting_started);
        // The new modal measures its contents before accepting input.
        ui.render(&mut workspace, vec![]);
        ui.click(&mut workspace, "Pause indexing");
        assert!(workspace.search.index_paused());
        ui.click(&mut workspace, "Rebuild index");
        assert!(!workspace.search.index_paused());
        ui.click(&mut workspace, "Notification History");
        ui.click(&mut workspace, "Clear history");
        ui.click(&mut workspace, "Inspections");
        let frame = ui.render(&mut workspace, vec![]);
        assert!(MenuHarness::position(&frame, "Reload from disk").is_some());
        ui.click(&mut workspace, "Editor Display");
        let frame = ui.render(&mut workspace, vec![]);
        assert!(
            MenuHarness::position(&frame, "Keep block headers visible while scrolling").is_some()
        );
        Ok(())
    }

    #[test]
    fn rainbow_brackets_preference_and_command_share_the_saved_setting() -> io::Result<()> {
        use super::super::{appearance_settings, preferences::Page};
        let project = tempfile::tempdir()?;
        let settings = project.path().join("appearance.json");
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut ui = MenuHarness::new();
        appearance_settings::install(&ui.ctx, Some(settings.clone()), Vec::new());
        ui.render(&mut workspace, vec![]);
        workspace.open_preferences(Page::Tabs, &ui.ctx);
        ui.wait_for(&mut workspace, "Rainbow brackets");
        ui.click(&mut workspace, "Rainbow brackets");
        ui.click(&mut workspace, "Close");
        for expected in [false, true] {
            if expected {
                workspace.run_action(commands()["Toggle Rainbow Brackets"].1, &ui.ctx);
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while appearance_settings::persisting(&ui.ctx) {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let saved: serde_json::Value = serde_json::from_slice(&fs::read(&settings)?)?;
            assert_eq!(saved["editor"]["appearance"]["rainbow"], expected);
        }
        Ok(())
    }

    #[test]
    fn preferences_font_applies_across_projects_and_reloads_after_restart() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let path = root.join("sample.rs");
        let source = "fn sample() {}\n";
        fs::write(&path, source)?;
        let settings_path = root.join("test-appearance.json");
        let mut editor_window = Workspace::new(Project::open(&root)?);
        editor_window.editor.open(&path)?;
        let other_project = tempfile::tempdir()?;
        let mut other = Workspace::new(Project::open(other_project.path())?);
        let mut ui = MenuHarness::new();
        super::super::appearance_settings::install(
            &ui.ctx,
            Some(settings_path.clone()),
            Vec::new(),
        );
        ui.render(&mut other, vec![]);
        ui.render(&mut editor_window, vec![]);
        let (key, modifiers) = if cfg!(target_os = "macos") {
            (egui::Key::Comma, Modifiers::MAC_CMD | Modifiers::COMMAND)
        } else {
            (
                egui::Key::S,
                Modifiers::CTRL | Modifiers::ALT | Modifiers::COMMAND,
            )
        };
        ui.render(
            &mut editor_window,
            vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }],
        );
        assert!(editor_window.editor_settings_open());
        ui.click(&mut editor_window, "Editor Font");
        let frame = ui.render(&mut editor_window, vec![]);
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
        let size = nodes
            .iter()
            .find_map(|(id, node)| {
                (node.role() == Role::SpinButton && node.numeric_value() == Some(14.0))
                    .then_some(*id)
            })
            .expect("font size control");
        let family = nodes
            .iter()
            .find_map(|(id, node)| {
                (node.role() == Role::ComboBox && node.value() == Some("JetBrains Mono (default)"))
                    .then_some(*id)
            })
            .expect("font family picker");
        ui.render(
            &mut editor_window,
            vec![
                Event::AccessKitActionRequest(ActionRequest {
                    action: Action::SetValue,
                    target: size,
                    data: Some(ActionData::NumericValue(18.0)),
                }),
                Event::AccessKitActionRequest(ActionRequest {
                    action: Action::Click,
                    target: family,
                    data: None,
                }),
            ],
        );
        ui.activate(&mut editor_window, "Hack (bundled)");
        ui.wait_for(&mut editor_window, "Apply");
        assert_eq!(
            editor_window.editor.font_id().family,
            egui::FontFamily::Monospace
        );
        assert_eq!(
            editor_window.editor.font_size(),
            crate::editor::DEFAULT_FONT_SIZE
        );
        ui.click(&mut editor_window, "Apply");
        ui.render(&mut editor_window, vec![]);
        let applied = editor_window.editor.font_id();
        assert!(matches!(applied.family, egui::FontFamily::Name(_)));
        assert_eq!(applied.size, 18.0);
        assert!(editor_window.editor_settings_open());
        ui.click(&mut editor_window, "Close");
        assert!(!editor_window.editor_settings_open());
        assert_eq!(editor_window.editor.active_document().unwrap().text, source);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !settings_path.is_file() {
            assert!(
                std::time::Instant::now() < deadline,
                "font preference was not saved"
            );
            ui.render(&mut editor_window, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
        assert_eq!(saved["editor_font"], "Hack (bundled)");
        while other.editor.font_size() != 18.0
            || other.editor.font_id().family == egui::FontFamily::Monospace
        {
            assert!(
                std::time::Instant::now() < deadline,
                "second window did not use the shared font"
            );
            ui.render(&mut other, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut reopened = Workspace::new(Project::open(&root)?);
        let mut reopened_ui = MenuHarness::new();
        super::super::appearance_settings::install(
            &reopened_ui.ctx,
            Some(settings_path),
            Vec::new(),
        );
        while reopened.editor.font_id() != applied {
            assert!(
                std::time::Instant::now() < deadline,
                "shared font did not reload"
            );
            reopened_ui.render(&mut reopened, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    #[test]
    fn refactor_menu_previews_sql_changes_before_staging() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let path = root.join("schema.sql");
        let original = "CREATE TABLE inventory (id integer);\n";
        fs::write(&path, original)?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&path)?;
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Refactor");
        ui.click(&mut workspace, "Modify Object…");
        assert!(workspace.refactor_menu_open());
        let tab = |pressed| Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        ui.render(&mut workspace, vec![tab(true), tab(false)]);
        ui.render(&mut workspace, vec![Event::Text("nickname TEXT".into())]);
        ui.click(&mut workspace, "Review Changes");

        ui.wait_for(&mut workspace, "Apply changes");
        assert_eq!(workspace.editor.active_document().unwrap().text, original);
        ui.click(&mut workspace, "Apply changes");
        ui.render(&mut workspace, vec![]);
        let staged = &workspace.editor.active_document().unwrap().text;
        assert!(
            staged.contains(r#"ADD COLUMN "nickname" TEXT"#),
            "Editor content {staged:?}, review panel {:?}, status {:?}",
            workspace.intelligence.panel_title(),
            workspace.intelligence.status()
        );
        assert_eq!(fs::read_to_string(path)?, original);
        Ok(())
    }

    #[test]
    fn code_generate_menu_reviews_and_stages_a_shell_loop() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let path = root.join("example.sh");
        fs::write(&path, "")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&path)?;
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Code");
        ui.click(&mut workspace, "Generate…");
        ui.click(&mut workspace, "For Loop");
        ui.click(&mut workspace, "Review Changes");
        ui.wait_for(&mut workspace, "Apply changes");
        assert!(workspace.editor.active_document().unwrap().text.is_empty());
        ui.click(&mut workspace, "Apply changes");
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "for item in \"$@\"; do\n    :\ndone"
        );
        assert_eq!(fs::read_to_string(path)?, "");
        Ok(())
    }

    #[test]
    #[ignore = "requires a Python 3 interpreter on PATH"]
    fn refactor_package_move_keeps_the_relocated_editor_buffer_current() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let package = root.join("pkg");
        fs::create_dir(&package)?;
        fs::write(package.join("__init__.py"), "")?;
        fs::write(package.join("sibling.py"), "")?;
        let path = package.join("util.py");
        let target = package.join("util/__init__.py");
        let original = "from . import sibling\n";
        let relocated = "from .. import sibling\n";
        fs::write(&path, original)?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&path)?;
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Refactor");
        ui.activate(&mut workspace, "Convert to Python Package");
        ui.click(&mut workspace, "Review Changes");
        ui.wait_for(&mut workspace, "Apply File Changes");
        assert!(!target.exists());
        assert_eq!(fs::read_to_string(&path)?, original);
        ui.click(&mut workspace, "Apply File Changes");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        while workspace.refactor_menu_open() {
            ui.render(&mut workspace, vec![]);
            assert!(
                std::time::Instant::now() < deadline,
                "Package conversion did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(&target)?, relocated);
        assert_eq!(workspace.editor.active_path(), Some(target.as_path()));
        assert_eq!(workspace.editor.active_document().unwrap().text, relocated);
        let edited = format!("{relocated}VALUE = 1\n");
        workspace
            .editor
            .restore_revision(&root, &target, edited.clone())?;
        workspace.editor.save_all()?;
        assert_eq!(fs::read_to_string(target)?, edited);
        Ok(())
    }

    #[test]
    fn tools_menu_opens_a_sarif_finding_in_the_editor() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let source = root.join("source.txt");
        fs::write(&source, "first line\nsecond line\n")?;
        fs::write(
            root.join("findings.sarif"),
            r#"{"runs":[{"results":[{"message":{"text":"Review this line"},"locations":[{
                "physicalLocation":{"artifactLocation":{"uri":"source.txt"},"region":{"startLine":2}}
            }]}]}]}"#,
        )?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Tools");
        ui.activate(&mut workspace, "Open SARIF Report…");
        let frame = ui.render(&mut workspace, vec![]);
        let input = frame
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.placeholder() == Some("SARIF report (.json or .sarif)"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .expect("SARIF report path field");
        ui.click_at(
            &mut workspace,
            Pos2::new(
                ((input.x0 + input.x1) * 0.5) as f32,
                ((input.y0 + input.y1) * 0.5) as f32,
            ),
        );
        ui.render(&mut workspace, vec![Event::Text("findings.sarif".into())]);
        ui.click(&mut workspace, "Apply");
        let finding = "Review this line · source.txt:2";
        ui.wait_for(&mut workspace, finding);
        ui.click(&mut workspace, finding);
        ui.wait_for_open(&mut workspace);
        assert_eq!(workspace.editor.active_path(), Some(source.as_path()));
        Ok(())
    }

    #[test]
    fn tools_menu_imports_openapi_and_reviews_requests_before_creating_a_file() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let spec = root.join("openapi.json");
        fs::write(
            &spec,
            r#"{"openapi":"3.1.0","servers":[{"url":"https://example.test/v1"}],"paths":{"/items":{"get":{"summary":"List items"}}}}"#,
        )?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&spec)?;
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Tools");
        ui.activate(&mut workspace, "HTTP Client");
        ui.activate(&mut workspace, "OpenAPI/Swagger Specification…");
        ui.click(&mut workspace, "Load Endpoints");
        ui.wait_for(&mut workspace, "Review Requests");
        ui.click(&mut workspace, "Review Requests");
        ui.wait_for(&mut workspace, "Create HTTP File");
        let target = root.join("openapi.http");
        assert!(!target.exists());
        ui.click(&mut workspace, "Create HTTP File");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        while workspace.editor.active_path() != Some(target.as_path()) {
            ui.render(&mut workspace, vec![]);
            assert!(
                std::time::Instant::now() < deadline,
                "The generated request file did not open."
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            fs::read_to_string(target)?,
            "### List items\nGET https://example.test/v1/items\n\n"
        );
        Ok(())
    }

    #[test]
    fn tools_menu_reviews_and_creates_setup_py() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let script = root.join("setup.py");
        let mut workspace = Workspace::new(Project::open(&root)?);
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Tools");
        ui.activate(&mut workspace, "Create setup.py");
        ui.click(&mut workspace, "Review Files");
        ui.wait_for(&mut workspace, "Create Files");
        assert!(!script.exists());
        ui.click(&mut workspace, "Create Files");

        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        while workspace.editor.active_path() != Some(script.as_path()) {
            ui.render(&mut workspace, vec![]);
            assert!(
                std::time::Instant::now() < deadline,
                "The reviewed setup.py did not open"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let source = fs::read_to_string(script)?;
        assert!(source.contains("from setuptools import find_packages, setup"));
        assert!(source.contains("version=\"0.1.0\""));
        assert_eq!(workspace.editor.active_document().unwrap().text, source);
        Ok(())
    }

    #[test]
    fn view_bidi_menu_opens_a_visual_preview_without_reordering_the_source() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let file = root.join("mixed.txt");
        let text = "abc אבג";
        fs::write(&file, text)?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&file)?;
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "View");
        ui.activate(&mut workspace, "Bidi Text Base Direction");
        ui.wait_for(&mut workspace, "Right-to-Left");
        ui.activate(&mut workspace, "Right-to-Left");
        assert_eq!(
            workspace.view_run.inspector_title(),
            Some("Bidirectional Text")
        );
        assert!(workspace.dock == Some(Dock::ViewTools));
        ui.wait_for(&mut workspace, "Copy Source");
        assert_eq!(workspace.editor.active_document().unwrap().text, text);
        assert_eq!(fs::read_to_string(file)?, text);
        Ok(())
    }

    #[test]
    fn run_menu_opens_project_scoped_run_target_settings() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        let mut ui = MenuHarness::new();
        ui.click(&mut workspace, "Run");
        ui.activate(&mut workspace, "Manage Run Targets…");
        ui.wait_for(&mut workspace, "Save Targets");
        ui.click(&mut workspace, "Save Targets");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        while workspace.view_run_open() {
            ui.render(&mut workspace, vec![]);
            assert!(
                std::time::Instant::now() < deadline,
                "Run target settings did not finish saving."
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let text = fs::read_to_string(root.join(".sill/run-targets.json"))?;
        let json: serde_json::Value = serde_json::from_str(&text)?;
        assert!(json["active"].is_null());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn terminal_dock_keeps_shell_input_visible_below_the_tabs() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let file = project.path().join("example.txt");
        fs::write(&file, "editor text")?;
        workspace.editor.open(&file)?;
        let mut ui = MenuHarness::new();
        ui.screen_size = vec2(710.0, 450.0);
        workspace
            .terminal
            .new_tab(workspace.project.root.clone(), Some("cat".into()), &ui.ctx)?;
        ui.click(&mut workspace, "Terminal (Alt+F12)");
        let frame = ui.render(&mut workspace, vec![]);
        let shell = frame.platform_output.ime.expect("focused terminal");
        assert!(shell.rect.height() >= 3.0 * shell.cursor_rect.height());
        assert!(shell.rect.contains_rect(shell.cursor_rect));
        assert!(shell.rect.bottom() <= ui.screen_size.y);
        ui.render(&mut workspace, vec![Event::Text("@".into())]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let frame = ui.render(&mut workspace, vec![]);
            if frame.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text)
                    if text.galley.text() == "@" && shape.clip_rect.intersect(shell.rect).contains(text.pos))
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing terminal echo"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            workspace.editor.active_document().unwrap().text,
            "editor text"
        );
        ui.click(&mut workspace, "Hide tool window (Shift+Esc)");
        assert!(workspace.dock.is_none());
        assert!(workspace.terminal.is_running());
        ui.click(&mut workspace, "Terminal (Alt+F12)");
        workspace.resize_dock_to = Some(145.0);
        let frame = ui.render(&mut workspace, vec![]);
        let resized = frame.platform_output.ime.expect("refocused terminal");
        assert!(resized.rect.height() < shell.rect.height());
        assert!(resized.rect.contains_rect(resized.cursor_rect));
        Ok(())
    }

    #[test]
    fn git_dock_resizes_with_a_consistent_gap_above_it() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let file = root.join("example.txt");
        fs::write(&file, "A line for Git Blame.\n".repeat(200))?;
        for args in [
            &["init", "-b", "main"][..],
            &["add", "--", "example.txt"],
            &["commit", "-m", "Example"],
            &["remote", "add", "origin", "."],
        ] {
            let output = std::process::Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Sill Test",
                    "-c",
                    "user.email=sill@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "core.hooksPath=.git/no-hooks",
                ])
                .args(args)
                .output()?;
            assert!(output.status.success(), "git {args:?}: {output:?}");
        }
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&file)?;
        let mut ui = MenuHarness::new();
        ui.screen_size = vec2(710.0, 450.0);
        let action =
            workspace
                .keymap
                .tooltip("Git Log", "Show Git Log", super::super::GIT_SHORTCUT);
        ui.click(&mut workspace, &action);
        ui.wait_for(&mut workspace, "Blame");
        ui.activate(&mut workspace, "Blame");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        loop {
            let frame = ui.render(&mut workspace, vec![]);
            if frame
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| {
                    node.value()
                        .or(node.label())
                        .is_some_and(|text| text.ends_with("A line for Git Blame."))
                })
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Git Blame did not load"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let editor_fill = workspace.editor.background();
        let dock_fill = theme::colors(&ui.ctx).panel;
        let divider = |frame: &egui::FullOutput, height: f32| {
            let painted = |fill| {
                frame.shapes.iter().filter_map(move |shape| {
                    let egui::Shape::Rect(rect) = &shape.shape else {
                        return None;
                    };
                    let visible = rect.rect.intersect(shape.clip_rect);
                    (rect.fill == fill && visible.x_range().contains(500.0)).then_some(visible)
                })
            };
            let editor = painted(editor_fill)
                .max_by(|a, b| a.height().total_cmp(&b.height()))
                .unwrap();
            let dock = painted(dock_fill)
                .max_by(|a, b| a.top().total_cmp(&b.top()))
                .unwrap();
            assert!(
                (editor.bottom() + f32::from(theme::PANEL_GAP) - dock.top()).abs() <= 1.0,
                "{editor:?} vs {dock:?}"
            );
            assert!(
                (dock.height() + f32::from(theme::PANEL_GAP) - height).abs() <= 1.0,
                "{dock:?} vs {height}"
            );
            dock.top() - f32::from(theme::PANEL_GAP)
        };
        let frame = ui.render(&mut workspace, vec![]);
        let start = Pos2::new(500.0, divider(&frame, workspace.dock_height.unwrap()) + 2.0);
        let end = start + vec2(0.0, 110.0);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let hover = ui.render(&mut workspace, vec![Event::PointerMoved(start)]);
        assert_eq!(
            hover.platform_output.cursor_icon,
            egui::CursorIcon::ResizeVertical
        );
        ui.render(&mut workspace, vec![button(start, true)]);
        let dragging = ui.render(&mut workspace, vec![Event::PointerMoved(end)]);
        divider(&dragging, 145.0);
        ui.render(&mut workspace, vec![button(end, false)]);
        let frame = ui.render(&mut workspace, vec![]);
        divider(&frame, 145.0);
        Ok(())
    }

    #[test]
    fn commit_sidebar_keeps_the_panel_gap_when_many_files_are_staged() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        fs::create_dir(root.join("changes"))?;
        for index in 0..18 {
            fs::write(
                root.join(format!("changes/entry-{index:02}.txt")),
                "Sample\n",
            )?;
        }
        for args in [&["init", "-b", "main"][..], &["add", "--", "changes"]] {
            let output = std::process::Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()?;
            assert!(output.status.success(), "git {args:?}: {output:?}");
        }
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&root.join("changes/entry-00.txt"))?;
        let mut ui = MenuHarness::new();
        ui.screen_size = vec2(1920.0, 1080.0);
        let commit = workspace.keymap.tooltip(
            "Commit",
            "Activate Commit Tool Window",
            super::super::COMMIT_SHORTCUT,
        );
        ui.click(&mut workspace, &commit);
        ui.wait_for(&mut workspace, "Unstage changes/entry-17.txt");

        let editor_fill = workspace.editor.background();
        let sidebar_fill = theme::colors(&ui.ctx).panel;
        let divider = |ui: &MenuHarness, frame: &egui::FullOutput, expected_width: f32| {
            let panel = egui::containers::panel::PanelState::load(
                &ui.ctx,
                egui::Id::new((ui.ctx.viewport_id(), "workspace-side-tool", "commit")),
            )
            .expect("Commit sidebar geometry")
            .rect;
            let painted = |fill| {
                frame
                    .shapes
                    .iter()
                    .find_map(|shape| {
                        let egui::Shape::Rect(rect) = &shape.shape else {
                            return None;
                        };
                        let visible = rect.rect.intersect(shape.clip_rect);
                        (rect.fill == fill && visible.height() > 900.0).then_some(visible)
                    })
                    .expect("workspace pane background")
            };
            let sidebar = painted(sidebar_fill);
            let editor = painted(editor_fill);
            assert!(
                (sidebar.right() + f32::from(theme::PANEL_GAP) - editor.left()).abs() <= 1.0,
                "{sidebar:?} vs {editor:?}"
            );
            assert!(
                (panel.width() - expected_width).abs() <= 1.0,
                "{panel:?} vs {expected_width}"
            );
            assert!(
                MenuHarness::position(frame, "Unstage changes/entry-00.txt")
                    .is_some_and(|position| sidebar.contains(position))
            );
            sidebar.right()
        };
        let frame = ui.render(&mut workspace, vec![]);
        let mut edge = divider(&ui, &frame, 310.0);
        let left = edge - 310.0;
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for width in [295.0_f32, 240.0, 170.0] {
            let start = Pos2::new(edge - 2.0, 470.0);
            let end = Pos2::new(left + width, start.y);
            ui.render(&mut workspace, vec![Event::PointerMoved(start)]);
            ui.render(&mut workspace, vec![button(start, true)]);
            let dragging = ui.render(&mut workspace, vec![Event::PointerMoved(end)]);
            divider(&ui, &dragging, width.max(190.0));
            ui.render(&mut workspace, vec![button(end, false)]);
            let frame = ui.render(&mut workspace, vec![]);
            edge = divider(&ui, &frame, width.max(190.0));
        }
        ui.activate(&mut workspace, "Unstage changes/entry-00.txt");
        ui.wait_for(&mut workspace, "Stage changes/entry-00.txt");
        Ok(())
    }

    #[test]
    fn git_toolbar_adds_a_remote_and_history_search_opens_a_file_diff() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let git = |args: &[&str]| -> io::Result<String> {
            let output = std::process::Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Sill Test",
                    "-c",
                    "user.email=sill@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "core.hooksPath=.git/no-hooks",
                ])
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        };
        git(&["init", "-b", "main"])?;
        git(&["commit", "--allow-empty", "-m", "Base"])?;
        git(&["switch", "-c", "feature"])?;
        fs::write(root.join("feature.txt"), "feature content\n")?;
        fs::write(root.join("feature[2].txt"), "second file\n")?;
        git(&["add", "--", "feature.txt", "feature[2].txt"])?;
        git(&["commit", "-m", "Add feature"])?;
        git(&["switch", "main"])?;
        git(&["commit", "--allow-empty", "-m", "Main change"])?;
        git(&["merge", "--no-ff", "-m", "Merge feature", "feature"])?;

        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.dock_menu.heights[super::super::dock_menu::dock_index(Dock::Git)] = Some(460.0);
        let mut ui = MenuHarness::new();
        ui.render(&mut workspace, vec![]);
        ui.click(&mut workspace, "Git");
        let (shortcut, _) = commands()["Show Git Log"];
        let log_action = format!("Show VCS Log {shortcut}");
        ui.wait_for(&mut workspace, &log_action);
        ui.click(&mut workspace, &log_action);
        ui.wait_for(&mut workspace, "feature");
        let frame = ui.render(&mut workspace, vec![]);
        let feature = MenuHarness::position(&frame, "feature").unwrap();
        ui.pointer_click(
            &mut workspace,
            feature,
            PointerButton::Secondary,
            Modifiers::NONE,
        );
        ui.wait_for(&mut workspace, "Show Branch History");
        ui.click(&mut workspace, "Show Branch History");
        ui.wait_for(&mut workspace, "All branches");
        ui.click(&mut workspace, "All branches");
        ui.wait_for(&mut workspace, "Remote");
        ui.click(&mut workspace, "Remote");
        ui.click(&mut workspace, "Add Remote…");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        let input = loop {
            let frame = ui.render(&mut workspace, vec![]);
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            if let Some((_, input)) = nodes.iter().find(|(_, node)| {
                node.role() == egui::accesskit::Role::TextInput
                    && node.labelled_by().iter().any(|label| {
                        nodes.iter().any(|(id, node)| {
                            label == id && node.value().or(node.label()) == Some("Repository")
                        })
                    })
            }) {
                let rect = input.bounds().expect("remote URL input bounds");
                break Pos2::new(
                    ((rect.x0 + rect.x1) * 0.5) as f32,
                    ((rect.y0 + rect.y1) * 0.5) as f32,
                );
            }
            assert!(
                std::time::Instant::now() < deadline,
                "remote URL input did not load"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        for pressed in [true, false] {
            ui.render(
                &mut workspace,
                vec![
                    Event::PointerMoved(input),
                    Event::PointerButton {
                        pos: input,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        ui.render(
            &mut workspace,
            vec![Event::Text(root.display().to_string())],
        );
        ui.wait_for(&mut workspace, "Add Remote");
        ui.click(&mut workspace, "Add Remote");
        ui.wait_for(&mut workspace, "origin");
        assert_eq!(
            git(&["remote", "get-url", "origin"])?,
            root.display().to_string()
        );
        ui.click(&mut workspace, "Close");

        let merge_row = format!(
            "Merge feature, Sill Test, {}",
            git(&["show", "-s", "--format=%as"])?
        );
        ui.wait_for(&mut workspace, &merge_row);
        ui.click(&mut workspace, &merge_row);
        ui.render_with_modifiers(
            &mut workspace,
            vec![Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::ALT,
            }],
            Modifiers::ALT,
        );
        ui.wait_for(&mut workspace, "Copy Revision");
        ui.click(&mut workspace, "Copy Revision");

        let frame = ui.render(&mut workspace, vec![]);
        let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
        let input = nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::TextInput
                    && node.labelled_by().iter().any(|label| {
                        nodes.iter().any(|(id, node)| {
                            label == id && node.value().or(node.label()) == Some("Find commits")
                        })
                    }))
                .then(|| node.bounds())
                .flatten()
            })
            .expect("commit search field");
        ui.click_at(
            &mut workspace,
            Pos2::new(
                ((input.x0 + input.x1) * 0.5) as f32,
                ((input.y0 + input.y1) * 0.5) as f32,
            ),
        );
        ui.render(&mut workspace, vec![Event::Text("merge feature".into())]);
        ui.wait_for(&mut workspace, "Next Match");
        ui.click(&mut workspace, "Next Match");
        ui.wait_for(&mut workspace, "A  feature.txt");
        let frame = ui.render(&mut workspace, vec![]);
        let changed_file = MenuHarness::position(&frame, "A  feature.txt").unwrap();
        ui.pointer_click(
            &mut workspace,
            changed_file,
            PointerButton::Secondary,
            Modifiers::NONE,
        );
        ui.wait_for(&mut workspace, "Show File History");
        ui.click(&mut workspace, "Show Diff");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        loop {
            let frame = ui.render(&mut workspace, vec![]);
            let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
            if nodes.iter().any(|(_, node)| {
                node.value().or(node.label()) == Some("diff --git a/feature.txt b/feature.txt")
            }) && !nodes.iter().any(|(_, node)| {
                node.value().or(node.label())
                    == Some("diff --git a/feature[2].txt b/feature[2].txt")
            }) {
                break;
            }
            if std::time::Instant::now() >= deadline {
                let labels = nodes
                    .iter()
                    .filter_map(|(_, node)| node.value().or(node.label()))
                    .collect::<Vec<_>>();
                panic!("Merge diff did not load. Rendered controls {labels:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    #[test]
    fn restricted_project_can_edit_and_grant_session_trust_without_losing_edits() -> io::Result<()>
    {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let file = root.join("sample.txt");
        fs::write(&file, "original")?;
        let mut workspace = Workspace::open_project(Project::open(&root)?);
        workspace
            .editor
            .restore_revision(&root, &file, "edited".into())?;
        let mut ui = MenuHarness::new();
        ui.wait_for(&mut workspace, "Trust once");
        assert!(!workspace.trust.enabled);
        assert!(workspace.search.restricted);
        assert!(!workspace.workspace_actions_available());
        assert_eq!(workspace.git.status_revision, 0);
        ui.click(&mut workspace, "Trust once");
        assert!(workspace.trust.enabled);
        assert!(!workspace.search.restricted);
        assert!(workspace.editor.has_dirty());
        assert_eq!(workspace.editor.code_source(&file)?, "edited");
        assert_eq!(fs::read_to_string(file)?, "original");
        Ok(())
    }

    #[test]
    fn editor_merges_disk_changes_and_save_as_switches_without_overwriting() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let file = root.join("source.txt");
        let copy = root.join("source.local.txt");
        fs::write(&file, "one\r\ntwo\r\nthree\r\n")?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace
            .editor
            .restore_revision(&root, &file, "editor\ntwo\nthree\n".into())?;
        fs::write(&file, "one\r\ntwo\r\ndisk\r\n")?;
        let mut ui = MenuHarness::new();
        workspace.run_action(WorkspaceAction::Save, &ui.ctx);
        ui.wait_for(&mut workspace, "Merge with Disk…");
        ui.click(&mut workspace, "Merge with Disk…");
        ui.wait_for(&mut workspace, "Apply to Editor");
        ui.activate(&mut workspace, "Apply to Editor");
        assert_eq!(workspace.editor.code_source(&file)?, "editor\ntwo\ndisk\n");
        assert!(workspace.editor.has_dirty());
        fs::write(&file, "changed again")?;
        workspace.run_action(WorkspaceAction::Save, &ui.ctx);
        ui.wait_for(&mut workspace, "Merge with Disk…");
        assert_eq!(fs::read_to_string(&file)?, "changed again");
        workspace.run_action(commands()["Save As…"].1, &ui.ctx);
        ui.wait_for(&mut workspace, "Save As");
        ui.click(&mut workspace, "Save As");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while workspace.editor.active_path() != Some(copy.as_path()) {
            ui.render(&mut workspace, vec![]);
            assert!(
                std::time::Instant::now() < deadline,
                "Save As failed: {:?}",
                workspace.error
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(fs::read_to_string(&copy)?, "editor\r\ntwo\r\ndisk\r\n");
        assert_eq!(fs::read_to_string(&file)?, "changed again");
        assert!(!workspace.editor.has_dirty());
        Ok(())
    }

    #[test]
    fn review_and_diagnostics_actions_open_from_the_command_catalog() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut ui = MenuHarness::new();
        ui.wait_for(&mut workspace, "More Task Actions");
        while workspace.navigation_tools.restoring() {
            ui.render(&mut workspace, vec![]);
        }
        workspace.run_action(commands()["Code Review & CI…"].1, &ui.ctx);
        ui.wait_for(&mut workspace, "Load open requests");
        ui.click(&mut workspace, "CircleCI");
        ui.wait_for(&mut workspace, "Recent pipelines");
        ui.click(&mut workspace, "Accounts & clone");
        ui.wait_for(&mut workspace, "Verify account");
        ui.click(&mut workspace, "Close");
        workspace.run_action(commands()["Activity Monitor…"].1, &ui.ctx);
        ui.wait_for(&mut workspace, "Pause indexing");
        ui.click(&mut workspace, "Pause indexing");
        assert!(workspace.search.index_paused());
        ui.click(&mut workspace, "Collect Troubleshooting Information");
        ui.wait_for(&mut workspace, "Copy diagnostics JSON");
        Ok(())
    }

    #[test]
    fn commit_coverage_opens_the_first_missed_change_and_flags_edits() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let file = root.join("sample.txt");
        fs::write(&file, "one\ntwo\nthree\n")?;
        for args in [
            &["init", "-b", "main"][..],
            &["add", "sample.txt"],
            &[
                "-c",
                "user.name=Sill",
                "-c",
                "user.email=sill@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=.git/no-hooks",
                "commit",
                "-m",
                "base",
            ],
        ] {
            let output = std::process::Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        fs::write(&file, "one\nsecond\nthird\n")?;
        let report = root.join("lcov.info");
        fs::write(
            &report,
            "SF:sample.txt\nDA:1,0\nDA:2,1\nDA:3,0\nend_of_record\n",
        )?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.tests.changed.started = Some(fs::metadata(&report)?.modified()?);
        workspace.tests.report = Some((
            super::super::run_menu::import_config(),
            crate::testing::TestReport {
                coverage: crate::testing::import_coverage(&report, &root)?,
                ..Default::default()
            },
        ));
        let mut ui = MenuHarness::new();
        ui.wait_for(&mut workspace, "Git Branch: main");
        let commit = workspace.keymap.tooltip(
            "Commit",
            "Activate Commit Tool Window",
            super::super::COMMIT_SHORTCUT,
        );
        ui.click(&mut workspace, &commit);
        ui.click(&mut workspace, "Changed line coverage");
        // Workspace rendering swaps in a cached style. Complete the expansion
        // in the context before hit testing a link inside the clipped panel.
        ui.ctx.clear_animations();
        ui.wait_for(&mut workspace, "sample.txt · 1/2 (50%)");
        // Wait for the comparison against the latest Git revision.
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        while !workspace
            .tests
            .changed
            .settled(workspace.git.status_revision)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "Coverage did not settle"
            );
            ui.render(&mut workspace, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        ui.activate(&mut workspace, "sample.txt · 1/2 (50%)");
        assert!(
            workspace.editor.opening_file() || workspace.editor.active_path().is_some(),
            "Coverage link did not request a file: {:?}",
            workspace.error
        );
        ui.wait_for_open(&mut workspace);
        ui.render(&mut workspace, vec![]);
        assert_eq!(workspace.editor.active_path(), Some(file.as_path()));
        assert_eq!(workspace.editor.cursor_position(), Some((3, 1)));
        workspace
            .editor
            .restore_revision(&root, &file, "editing".into())?;
        let frame = ui.render(&mut workspace, vec![]);
        assert!(
            frame
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
            if text.galley.text() == "sample.txt · stale, rerun coverage"))
        );
        Ok(())
    }

    #[test]
    fn bitbucket_permalink_copies_the_committed_selection_from_the_editor() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let path = root.join("notes #1.txt");
        fs::write(&path, "first\nsecond\nthird\n")?;
        let git = |args: &[&str]| -> io::Result<String> {
            let output = std::process::Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Sill",
                    "-c",
                    "user.email=sill@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "core.hooksPath=.git/no-hooks",
                ])
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        };
        git(&["init", "-b", "main"])?;
        git(&["add", "--", "notes #1.txt"])?;
        git(&["commit", "-m", "Initial"])?;
        git(&[
            "remote",
            "add",
            "origin",
            "git@bitbucket.org:team/project.git",
        ])?;
        let head = git(&["rev-parse", "HEAD"])?;

        let mut workspace = Workspace::new(Project::open(&root)?);
        let mut ui = MenuHarness::new();
        workspace
            .editor
            .restore_revision(&root, &path, "added\nfirst\nsecond\nthird\n".into())?;
        ui.wait_for(&mut workspace, "Git Branch: main");
        workspace.editor.select_source_range(6..19);
        ui.render(&mut workspace, vec![]);
        assert_eq!(workspace.editor.selection_lines(), Some((2, 3)));
        let (_, action) = commands()["Copy Link to Bitbucket Repository"];
        workspace.run_action(action, &ui.ctx);
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        loop {
            let output = ui.render(&mut workspace, vec![]);
            if let Some(link) =
                output
                    .platform_output
                    .commands
                    .iter()
                    .find_map(|command| match command {
                        egui::OutputCommand::CopyText(text) => Some(text),
                        _ => None,
                    })
            {
                assert_eq!(
                    link,
                    &format!(
                        "https://bitbucket.org/team/project/src/{head}/notes%20%231.txt#lines-1:2"
                    )
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "No link copied: {:?}",
                workspace.error
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(workspace.editor.has_dirty());
        assert_eq!(fs::read_to_string(path)?, "first\nsecond\nthird\n");
        Ok(())
    }

    #[test]
    fn git_fetch_errors_appear_in_bottom_left_toasts_with_the_dock_closed() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        for args in [
            &["init", "-b", "main"][..],
            &["remote", "add", "origin", "missing-remote.git"],
        ] {
            let output = std::process::Command::new("git")
                .current_dir(project.path())
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut ui = MenuHarness::new();
        workspace.run_menu_action(Action::GitLog, &ui.ctx);
        ui.wait_for(&mut workspace, "Fetch");
        ui.click(&mut workspace, "Fetch");
        ui.wait_for(&mut workspace, "Dismiss Git error");

        let frame = ui.render(&mut workspace, vec![]);
        assert!(MenuHarness::position(&frame, "Dismiss Git message").is_none());
        workspace.hide_dock();
        let frame = ui.render(&mut workspace, vec![]);
        let dismiss =
            MenuHarness::position(&frame, "Dismiss Git error").expect("visible Git toast");
        assert!(
            dismiss.x < 420.0 && dismiss.y > ui.screen_size.y - 200.0,
            "{dismiss:?}"
        );
        let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, node)| {
            node.value()
                .or(node.label())
                .is_some_and(|text| text.contains("missing-remote.git"))
        }));
        assert!(
            MenuHarness::position(&ui.render(&mut workspace, vec![]), "Copy Git error").is_some()
        );
        ui.click(&mut workspace, "Dismiss Git error");
        let frame = ui.render(&mut workspace, vec![]);
        assert!(MenuHarness::position(&frame, "Dismiss Git error").is_none());
        Ok(())
    }

    #[test]
    fn git_pull_offers_cancel_merge_and_rebase_for_diverged_branches() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let remote = project.path().join("remote");
        fs::create_dir(&remote)?;
        let git = |root: &std::path::Path, args: &[&str]| -> io::Result<String> {
            let output = std::process::Command::new("git")
                .current_dir(root)
                .args([
                    "-c",
                    "user.name=Sill Test",
                    "-c",
                    "user.email=sill@example.invalid",
                    "-c",
                    "commit.gpgSign=false",
                    "-c",
                    "core.hooksPath=.git/no-hooks",
                ])
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        };
        git(&remote, &["init", "-b", "main"])?;
        git(&remote, &["config", "core.autocrlf", "false"])?;
        git(&remote, &["commit", "--allow-empty", "-m", "Base"])?;
        for name in ["merge", "rebase"] {
            let local = project.path().join(name);
            git(project.path(), &["clone", "remote", name])?;
            for (key, value) in [
                ("user.name", "Sill Test"),
                ("user.email", "sill@example.invalid"),
                ("commit.gpgSign", "false"),
                ("core.hooksPath", ".git/no-hooks"),
                ("core.autocrlf", "false"),
                ("pull.ff", "only"),
            ] {
                git(&local, &["config", key, value])?;
            }
            fs::write(local.join("local.txt"), "local\n")?;
            git(&local, &["add", "local.txt"])?;
            git(&local, &["commit", "-m", "Local change"])?;
        }
        fs::write(remote.join("remote.txt"), "remote\n")?;
        git(&remote, &["add", "remote.txt"])?;
        git(&remote, &["commit", "-m", "Remote change"])?;
        let upstream = git(&remote, &["rev-parse", "HEAD"])?;

        for (name, choice) in [
            ("merge", "Merge into Current"),
            ("rebase", "Rebase onto Upstream"),
        ] {
            let local = project.path().join(name);
            let before = git(&local, &["rev-parse", "HEAD"])?;
            let mut workspace = Workspace::new(Project::open(&local)?);
            let mut ui = MenuHarness::new();
            workspace.run_menu_action(Action::GitLog, &ui.ctx);
            ui.wait_for(&mut workspace, "Pull");
            ui.click(&mut workspace, "Pull");
            ui.wait_for(&mut workspace, "Rebase onto Upstream");
            assert_eq!(git(&local, &["rev-parse", "HEAD"])?, before);
            assert_eq!(git(&local, &["rev-parse", "origin/main"])?, upstream);
            assert!(git(&local, &["for-each-ref", "refs/sill/pull"])?.is_empty());
            assert!(!local.join("remote.txt").exists());
            ui.click(&mut workspace, "Cancel");
            ui.wait_for(&mut workspace, "Pull");
            assert_eq!(git(&local, &["rev-parse", "HEAD"])?, before);
            ui.click(&mut workspace, "Pull");
            ui.wait_for(&mut workspace, choice);
            ui.click(&mut workspace, choice);
            let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
            // Rebase temporarily detaches HEAD at upstream before replaying local.txt.
            // Wait for the branch update before inspecting the resulting working tree.
            while git(&local, &["rev-parse", "refs/heads/main"])? == before {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{choice} did not complete"
                );
                ui.render(&mut workspace, vec![]);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(fs::read_to_string(local.join("local.txt"))?, "local\n");
            assert_eq!(fs::read_to_string(local.join("remote.txt"))?, "remote\n");
            let parents = git(&local, &["show", "-s", "--format=%P", "HEAD"])?;
            if name == "merge" {
                assert_eq!(parents, format!("{before} {upstream}"));
            } else {
                assert_eq!(parents, upstream);
            }
        }
        Ok(())
    }

    #[test]
    fn git_branch_widget_commit_panel_and_merge_menu_use_the_workspace_repository() -> io::Result<()>
    {
        let project = tempfile::tempdir()?;
        let remote = tempfile::tempdir()?;
        assert!(
            std::process::Command::new("git")
                .current_dir(remote.path())
                .args(["init", "--bare", "-b", "main"])
                .output()?
                .status
                .success()
        );
        for args in [
            &["init", "-b", "main"][..],
            &["config", "user.name", "Sill Test"],
            &["config", "user.email", "sill@example.invalid"],
            &["config", "commit.gpgSign", "false"],
            &["config", "core.hooksPath", ".git/no-hooks"],
            &["config", "core.autocrlf", "false"],
            &[
                "-c",
                "user.name=Sill Test",
                "-c",
                "user.email=sill@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "Base",
            ],
            &["branch", "feature"],
            &["remote", "add", "origin", remote.path().to_str().unwrap()],
        ] {
            let output = std::process::Command::new("git")
                .current_dir(project.path())
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut ui = MenuHarness::new();
        ui.wait_for(&mut workspace, "Git Branch: main");
        ui.click(&mut workspace, "Git Branch: main");
        ui.wait_for(&mut workspace, "Manage Branches…");
        assert!(workspace.dock.is_none());
        ui.click(&mut workspace, "Manage Branches…");
        assert!(workspace.git.menu_open());
        ui.click(&mut workspace, "Close");

        fs::write(project.path().join("notes.txt"), "Review this change\n")?;
        workspace.git.refresh();
        let commit = workspace.keymap.tooltip(
            "Commit",
            "Activate Commit Tool Window",
            super::super::COMMIT_SHORTCUT,
        );
        ui.click(&mut workspace, &commit);
        assert!(workspace.dock == Some(Dock::Commit));
        ui.wait_for(&mut workspace, "Stage notes.txt");
        assert!(
            std::process::Command::new("git")
                .current_dir(project.path())
                .args(["diff", "--cached", "--quiet"])
                .status()?
                .success()
        );
        ui.wait_for(&mut workspace, "Untracked, notes.txt");
        ui.click(&mut workspace, &commit);
        ui.click(&mut workspace, &commit);
        ui.wait_for(&mut workspace, "Stage notes.txt");
        ui.click(&mut workspace, "Untracked, notes.txt");
        ui.click(&mut workspace, "Show Diff");
        ui.wait_for(&mut workspace, "Close Diff");
        ui.click(&mut workspace, "Close Diff");
        assert!(!workspace.git.has_change_review());
        ui.activate(&mut workspace, "Stage notes.txt");
        ui.wait_for(&mut workspace, "Unstage notes.txt");
        ui.activate(&mut workspace, "Unstage notes.txt");
        ui.wait_for(&mut workspace, "Stage notes.txt");
        fs::write(project.path().join("second.txt"), "Second change\n")?;
        workspace.git.refresh();
        ui.wait_for(&mut workspace, "Stage second.txt");
        ui.click(&mut workspace, "Stage All");
        ui.wait_for(&mut workspace, "Added, notes.txt");
        ui.wait_for(&mut workspace, "Added, second.txt");
        ui.click(&mut workspace, "Unstage All");
        ui.wait_for(&mut workspace, "Untracked, notes.txt");
        ui.wait_for(&mut workspace, "Untracked, second.txt");
        ui.click(&mut workspace, "Untracked, notes.txt");
        let frame = ui.render(&mut workspace, vec![]);
        let second = MenuHarness::position(&frame, "Untracked, second.txt").unwrap();
        ui.pointer_click(
            &mut workspace,
            second,
            PointerButton::Primary,
            Modifiers::SHIFT,
        );
        ui.click(&mut workspace, "Stage Selected");
        ui.wait_for(&mut workspace, "Added, notes.txt");
        ui.wait_for(&mut workspace, "Added, second.txt");
        ui.click(&mut workspace, "Git");
        let (shortcut, _) = commands()["Commit Changes…"];
        ui.click(&mut workspace, &format!("Commit… {shortcut}"));
        ui.render(
            &mut workspace,
            vec![Event::Text(
                "Describe the change\n\nKeep the review notes.".into(),
            )],
        );
        ui.screen_size = vec2(520.0, 380.0);
        let frame = ui.render(&mut workspace, vec![]);
        for label in ["Commit Staged", "Commit and Push…"] {
            let position = MenuHarness::position(&frame, label).expect(label);
            assert!(
                position.y > 0.0 && position.y < 336.0,
                "{label} is clipped at {position:?}"
            );
        }
        ui.click(&mut workspace, "Commit and Push…");
        ui.wait_for(&mut workspace, "Push");
        let remote_head = || {
            std::process::Command::new("git")
                .current_dir(remote.path())
                .args(["show", "-s", "--format=%B", "refs/heads/main"])
                .output()
        };
        assert!(!remote_head()?.status.success());
        ui.click(&mut workspace, "Push");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        loop {
            let commit = remote_head()?;
            if commit
                .stdout
                .starts_with(b"Describe the change\n\nKeep the review notes.")
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Commit and push did not complete"
            );
            ui.render(&mut workspace, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        ui.screen_size = vec2(1000.0, 1000.0);
        fs::write(project.path().join("notes.txt"), "Review another change\n")?;
        workspace.git.refresh();
        ui.wait_for(&mut workspace, "Modified, notes.txt");
        ui.click(&mut workspace, "Modified, notes.txt");
        ui.click(&mut workspace, "Show Diff");
        ui.wait_for(&mut workspace, "Stage Block");
        ui.click(&mut workspace, "Stage Block");
        ui.wait_for(&mut workspace, "Unstage Block");
        ui.click(&mut workspace, "Roll Back Block…");
        ui.wait_for(&mut workspace, "Roll Back Block");
        ui.click(&mut workspace, "Roll Back Block");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        while fs::read_to_string(project.path().join("notes.txt"))? != "Review this change\n" {
            assert!(
                std::time::Instant::now() < deadline,
                "Block rollback did not complete"
            );
            ui.render(&mut workspace, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        fs::write(project.path().join("second.txt"), "Discard this edit\n")?;
        workspace.git.refresh();
        ui.wait_for(&mut workspace, "Modified, second.txt");
        ui.click(&mut workspace, "Modified, second.txt");
        ui.click(&mut workspace, "Show Diff");
        ui.wait_for(&mut workspace, "Roll Back File…");
        ui.click(&mut workspace, "Roll Back File…");
        ui.wait_for(&mut workspace, "Roll Back and Save Backup");
        ui.click(&mut workspace, "Roll Back and Save Backup");
        let deadline = std::time::Instant::now() + WORKER_TIMEOUT;
        while fs::read_to_string(project.path().join("second.txt"))? != "Second change\n" {
            let frame = ui.render(&mut workspace, vec![]);
            if std::time::Instant::now() >= deadline {
                let labels = frame
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .into_iter()
                    .filter_map(|(_, node)| node.value().or(node.label()).map(str::to_owned))
                    .collect::<Vec<_>>();
                panic!("File rollback did not complete. Rendered controls {labels:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        ui.click(&mut workspace, "Git");
        ui.wait_for(&mut workspace, "Merge…");
        ui.click(&mut workspace, "Merge…");
        assert!(workspace.git.menu_open());
        assert!(workspace.dock == Some(Dock::Git));
        assert_eq!(workspace.git.branch(), Some("main"));
        Ok(())
    }
}
