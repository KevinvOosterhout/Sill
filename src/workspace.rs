use crate::theme::{self, dialog};
use crate::{
    app::{self, ProjectRequest},
    artwork::{self, ArtworkCache},
    debugger::{Command as DebugCommand, Debugger},
    editing::EditorCommand,
    editor::{ContextMenus, Editor, EditorContextAction, Split, TestAction, TestGutter},
    file_browser::{FileBrowser, FileBrowserAction},
    git::{GitPanel, MenuAction as GitMenuAction, ShortcutAction as GitShortcut},
    history::LocalHistory,
    icons::{self, Icon as ToolIcon},
    intelligence::{Action as CodeAction, Intelligence},
    lsp::{Position, Span},
    project::{EntryStamp, LaunchSteps, Project},
    runner::{RunConfig, RunKind, Runner, TaskState},
    search::{Choice, Command, Scope, Search},
    terminal::Terminal,
    test_results_view::{TestPane, TestResultsView, TestViewAction},
    testing::{self, TestMode, TestReport, TestRun, TestSelector, TestStatus},
    theme::{
        quiet_button, settings::ThemeSettings, tool_window_frame, tool_window_header,
        tool_window_title,
    },
    tool_window::preview_frame,
};
use eframe::egui::{self, Color32, RichText, Stroke, pos2, vec2};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod activity;
mod agent_menu;
pub(crate) mod appearance_settings;
mod changed_coverage;
mod code_menu;
mod delivery;
mod deployment_menu;
mod dev_tools;
mod dock_menu;
mod edit_menu;
mod editor_font;
mod file_menu;
mod impact;
mod language_tools;
mod mcp_menu;
mod menus;
mod preferences;
#[cfg(target_os = "macos")]
pub(crate) use menus::macos as native_menu;
mod alternate_keymap;
mod navigation;
mod navigation_tools;
mod notifications;
mod profiles;
mod project_tools;
mod recovery;
mod refactor_menu;
mod run_menu;
mod run_sessions;
mod search_tools;
mod test_feedback;
mod toolbar;
mod tools_menu;
mod trust;
mod view_appearance;
mod view_run;
mod view_tools;
mod window_menu;
mod workflows;
use language_tools::LanguageTools;
use navigation::{BACK_SHORTCUT, FORWARD_SHORTCUT, LINE_SHORTCUT, LineDialog, shortcut_pressed};
use workflows::StopTarget;

const TASK_KINDS: [RunKind; 3] = [RunKind::Run, RunKind::Build, RunKind::Test];
const PROJECT_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘1"
} else {
    "Alt+1"
};
const RUN_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘4"
} else {
    "Alt+4"
};
const DEBUG_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘5"
} else {
    "Alt+5"
};
const PROBLEMS_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘6"
} else {
    "Alt+6"
};
const COMMIT_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘0"
} else {
    "Alt+0"
};
const GIT_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "⌘9"
} else {
    "Alt+9"
};

type AfterSave = Box<dyn FnOnce(&mut Workspace, &egui::Context) + Send>;

pub struct Workspace {
    pub project: Project,
    activity: activity::Activity,
    delivery: delivery::Delivery,
    trust: trust::Trust,
    pub editor: Editor,
    #[cfg(target_os = "macos")]
    pub(crate) window_controls: crate::app::macos_windows::WindowControls,
    intelligence: Intelligence,
    language_tools: LanguageTools,
    theme_settings: ThemeSettings,
    appearance: Arc<appearance_settings::Preferences>,
    editor_font: editor_font::Settings,
    theme_style: theme::WorkspaceStyle,
    tree: FileBrowser,
    search: Search,
    keymap: search_tools::Keymap,
    navigation_tools: navigation_tools::ProjectNavigation,
    project_tools: project_tools::ProjectTools,
    git: GitPanel,
    history: LocalHistory,
    recovery: recovery::Recovery,
    terminal: Terminal,
    debugger: Debugger,
    developer_tools: dev_tools::DeveloperTools,
    file_menu: file_menu::State,
    preferences: Option<preferences::Preferences>,
    getting_started: bool,
    edit_menu: edit_menu::State,
    code_menu: code_menu::State,
    refactor_menu: refactor_menu::State,
    window_menu: window_menu::State,
    run_menu: run_menu::State,
    tools_menu: tools_menu::State,
    view_appearance: view_appearance::State,
    view_run: view_run::State,
    view_tools: view_tools::State,
    mcp_menu: mcp_menu::State,
    dock_menu: dock_menu::State,
    agent_menu: agent_menu::State,
    deployment_menu: deployment_menu::State,
    autosave_requested: bool,
    after_save: Option<AfterSave>,
    launch_save_started: bool,
    next_disk_check: Instant,
    last_frame: Option<(Instant, egui::Rect, f32)>,
    tasks: [Runner; 3],
    runs: run_sessions::Runs,
    active_configurations: [Option<String>; 3],
    workflows: workflows::Workflows,
    feedback: test_feedback::Feedback,
    notifications: notifications::History,
    tests: Tests,
    selected_config: usize,
    output_kind: RunKind,
    show_project: bool,
    side_widths: [Option<f32>; 3],
    reset_widths: bool,
    dock: Option<Dock>,
    configuration: Option<ConfigDialog>,
    project_image: Option<artwork::Dialog>,
    new_entry: Option<NewEntry>,
    inline_creation: bool,
    go_to_line: Option<LineDialog>,
    error: Option<String>,
    close_confirmation: bool,
    close_after_formatting: bool,
    close_after_state: bool,
    focus_layout: Option<(bool, Option<Dock>)>,
    hidden_tools: Option<(bool, Option<Dock>)>,
    last_tool: Option<Dock>,
    high_contrast: bool,
    dock_height: Option<f32>,
    resize_dock_to: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Dock {
    Output,
    Debug,
    Developer,
    Terminal,
    Git,
    Code,
    Find,
    ViewTools,
    Commit,
}

#[derive(Clone, Copy)]
enum WorkspaceAction {
    RunAffected,
    Activity(bool),
    Delivery(delivery::Page, Option<delivery::Provider>),
    Search(Scope, bool),
    GoToLine,
    NavigateBack,
    NavigateForward,
    Editor(EditorCommand),
    EditorTool(crate::editor::EditorAction),
    ProjectTool(project_tools::Action),
    Navigation(navigation_tools::Action),
    SearchTool(search_tools::Action),
    FocusLayout,
    RestoreLayout,
    ToggleContrast,
    Preferences,
    EditorTheme,
    EditorFont,
    ResizeDock(i8),
    CloseTab,
    Split(Split),
    Unsplit,
    Code(CodeAction),
    Save,
    SaveAll,
    ToggleProject,
    NewProjectEntry,
    ToggleDock(Dock),
    ToggleStructure,
    ToggleOutput,
    HideActiveTool,
    ToggleToolWindows,
    LastToolWindow,
    RefreshProject,
    UndoBatch,
    SettingsPage(preferences::Page),
    RebuildIndex,
    Run(RunKind),
    RunSelected,
    RestartConfiguration,
    Debug,
    DebugTarget,
    Debugger(DebugCommand),
    FileMenu(file_menu::Action),
    EditMenu(edit_menu::Action),
    CodeMenu(code_menu::Action),
    RefactorMenu(refactor_menu::Action),
    WindowMenu(window_menu::Action),
    RunMenu(run_menu::Action),
    ToolsMenu(tools_menu::Action),
    ViewAppearance(view_appearance::Action),
    ViewRun(view_run::Action),
    ViewTools(view_tools::Action),
    McpMenu(mcp_menu::Action),
    DockMenu(dock_menu::Action),
    AgentMenu(agent_menu::Action),
    DeploymentMenu(deployment_menu::Action),
    Stop,
    Git(GitShortcut),
    GitMenu(GitMenuAction),
    Developer(dev_tools::Action),
    Breakpoint,
    Menu(menus::Action),
}

const NAVIGATION: [(&str, &str, WorkspaceAction); 10] = [
    (
        "Search Everywhere…",
        "Cmd/Ctrl+Shift+P",
        WorkspaceAction::Search(Scope::All, false),
    ),
    (
        "Quick Open…",
        "Cmd/Ctrl+P",
        WorkspaceAction::Search(Scope::Files, false),
    ),
    (
        "Go to Class…",
        "",
        WorkspaceAction::Search(Scope::Types, false),
    ),
    (
        "Find Symbol…",
        "Cmd/Ctrl+Shift+O",
        WorkspaceAction::Search(Scope::Symbols, false),
    ),
    (
        "Find Action…",
        "Cmd/Ctrl+Shift+A",
        WorkspaceAction::Search(Scope::Actions, false),
    ),
    (
        "Find in Files…",
        "Cmd/Ctrl+Shift+F",
        WorkspaceAction::Search(Scope::Text, false),
    ),
    (
        "Replace in Files…",
        "Cmd/Ctrl+Shift+R",
        WorkspaceAction::Search(Scope::Text, true),
    ),
    ("Go to Line…", LINE_SHORTCUT, WorkspaceAction::GoToLine),
    ("Back", BACK_SHORTCUT, WorkspaceAction::NavigateBack),
    (
        "Forward",
        FORWARD_SHORTCUT,
        WorkspaceAction::NavigateForward,
    ),
];

const PREFERENCES_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "Cmd+,"
} else {
    "Ctrl+Alt+S"
};

const EDITOR_ACTIONS: [(&str, &str, WorkspaceAction); 11] = [
    (
        "Preferences…",
        PREFERENCES_SHORTCUT,
        WorkspaceAction::Preferences,
    ),
    ("Editor Theme…", "", WorkspaceAction::EditorTheme),
    ("Editor Font…", "", WorkspaceAction::EditorFont),
    ("Split Right", "", WorkspaceAction::Split(Split::Right)),
    ("Split Below", "", WorkspaceAction::Split(Split::Below)),
    ("Remove Split", "", WorkspaceAction::Unsplit),
    ("Close Editor Tab", "Cmd/Ctrl+W", WorkspaceAction::CloseTab),
    (
        "Select Next Occurrence",
        "Cmd/Ctrl+D",
        WorkspaceAction::Editor(EditorCommand::SelectNext),
    ),
    (
        "Select All Occurrences",
        "Cmd/Ctrl+Shift+L",
        WorkspaceAction::Editor(EditorCommand::SelectAllMatches),
    ),
    (
        "Fold All",
        "",
        WorkspaceAction::Editor(EditorCommand::FoldAll),
    ),
    (
        "Unfold All",
        "",
        WorkspaceAction::Editor(EditorCommand::UnfoldAll),
    ),
];

#[derive(Default)]
struct Tests {
    impact: impact::Impact,
    changed: changed_coverage::Changed,
    active: Option<ActiveTest>,
    report: Option<(RunConfig, TestReport)>,
    view: TestResultsView,
    debugger_command: String,
    focus_debugger: bool,
    pending_report: Option<std::sync::mpsc::Receiver<ParsedTestReport>>,
}

type ParsedTestReport = (RunConfig, TestMode, io::Result<TestReport>);

struct ActiveTest {
    base: RunConfig,
    mode: TestMode,
    run: TestRun,
}

impl Workspace {
    #[cfg(test)]
    pub fn new(project: Project) -> Self {
        Self::build(project, true)
    }

    pub(crate) fn open_project(project: Project) -> Self {
        Self::build(project, false)
    }

    fn build(project: Project, trusted: bool) -> Self {
        let error = project.config_error.clone();
        let selected_config = project
            .configs
            .iter()
            .position(|config| config.kind == RunKind::Run)
            .unwrap_or_default();
        let mut intelligence = Intelligence::new(project.root.clone());
        intelligence.set_python_interpreter(project.python.interpreter(&project.root));
        let language_tools = LanguageTools::new(&project.root, trusted);
        intelligence.set_permissions(trusted, trusted && !cfg!(test));
        let mut trust = trust::Trust::default();
        trust.enabled = trusted;
        let mut search = Search::default();
        search.restricted = !trusted;
        let keymap = search_tools::Keymap::load(&project.root);
        let navigation_tools = navigation_tools::ProjectNavigation::new(&project.root);
        Self {
            #[cfg(target_os = "macos")]
            window_controls: Default::default(),
            git: GitPanel::new(project.root.clone()),
            history: LocalHistory::new(&project.root),
            recovery: Default::default(),
            theme_settings: ThemeSettings::default(),
            appearance: Arc::default(),
            editor_font: editor_font::Settings::new(egui::ViewportId::from_hash_of(&project.root)),
            theme_style: theme::WorkspaceStyle::default(),
            terminal: Terminal::default(),
            debugger: Debugger::default(),
            developer_tools: dev_tools::DeveloperTools::new(&project.root),
            file_menu: file_menu::State::default(),
            preferences: None,
            getting_started: false,
            edit_menu: edit_menu::State::default(),
            code_menu: code_menu::State::default(),
            refactor_menu: refactor_menu::State::default(),
            window_menu: window_menu::State::default(),
            run_menu: run_menu::State::default(),
            tools_menu: tools_menu::State::default(),
            view_appearance: view_appearance::State::default(),
            view_run: view_run::State::new(&project.root),
            view_tools: view_tools::State::default(),
            mcp_menu: mcp_menu::State::default(),
            dock_menu: dock_menu::State::default(),
            agent_menu: agent_menu::State::default(),
            deployment_menu: deployment_menu::State::default(),
            next_disk_check: Instant::now(),
            last_frame: None,
            project,
            editor: Editor::default(),
            intelligence,
            language_tools,
            tree: FileBrowser::default(),
            search,
            activity: Default::default(),
            delivery: Default::default(),
            trust,
            keymap,
            navigation_tools,
            project_tools: project_tools::ProjectTools::default(),
            tasks: TASK_KINDS.map(|_| Runner::for_output()),
            runs: run_sessions::Runs::default(),
            active_configurations: Default::default(),
            workflows: workflows::Workflows::default(),
            feedback: Default::default(),
            notifications: Default::default(),
            tests: Tests::default(),
            selected_config,
            output_kind: RunKind::Run,
            show_project: true,
            side_widths: [None; 3],
            reset_widths: true,
            dock: None,
            configuration: None,
            project_image: None,
            new_entry: None,
            inline_creation: false,
            go_to_line: None,
            autosave_requested: false,
            after_save: None,
            launch_save_started: false,
            error,
            close_confirmation: false,
            close_after_formatting: false,
            close_after_state: false,
            focus_layout: None,
            hidden_tools: None,
            last_tool: None,
            high_contrast: false,
            dock_height: None,
            resize_dock_to: None,
        }
    }

    pub fn viewport_id(&self) -> egui::ViewportId {
        egui::ViewportId::from_hash_of(&self.project.root)
    }

    pub(crate) fn show_project_open_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub(crate) fn take_git_project(&mut self) -> Option<PathBuf> {
        self.git.take_menu_open_project()
    }

    pub(crate) fn unsaved_edits(&self) -> bool {
        self.editor.has_dirty() || self.developer_tools.dirty() || self.edit_menu_dirty()
    }

    pub fn needs_close_confirmation(&self) -> bool {
        self.settings_operation_pending()
            || self.editor.copy_pending()
            || self.formatting_before_upload()
            || self.editor.has_dirty()
            || self.developer_tools.dirty()
            || self.developer_tools.running()
            || self.git.has_unsaved_drafts()
            || self.git.has_cancellable_task()
            || self.tasks.iter().any(Runner::is_running)
            || self.runs.running()
            || self.workflows.running()
            || self.language_tools.creating_python()
            || self.debugger.active()
            || self.terminal.is_running()
            || self.agent_menu.running()
            || self.project_tools.busy()
            || self.file_menu_working()
            || self.tools_menu_working()
            || self.deployment_menu_working()
            || self.edit_menu_dirty()
    }

    fn settings_operation_pending(&self) -> bool {
        self.trust.busy() || self.preferences.as_ref().is_some_and(|p| p.profiles.busy())
    }

    pub(crate) fn project_operation_pending(&self) -> bool {
        self.editor.autosaving()
            || self.settings_operation_pending()
            || self.editor.copy_pending()
            || self.formatting_before_upload()
            || self.project_tools.busy()
            || self.file_menu_working()
            || self.tools_menu_working()
            || self.deployment_menu_writing()
            || self.refactor_files_applying()
            || self.view_run_committing()
            || self
                .project_image
                .as_ref()
                .is_some_and(artwork::Dialog::saving)
    }

    pub(crate) fn autosave_on_blur(&mut self, ctx: &egui::Context, allowed: bool) {
        if !allowed
            || self.close_confirmation
            || self.close_after_state
            || self.editor.conflict_dialog_open()
            || self.editor.has_close_confirmation()
            || ctx.input(|input| input.viewport().close_requested())
        {
            self.autosave_requested = false;
            return;
        }
        self.autosave_requested |= ctx.input(|input| {
            input
                .raw
                .events
                .contains(&egui::Event::WindowFocused(false))
        });
        if self.autosave_requested
            && !self.project_operation_pending()
            && !self.formatting_before_upload()
        {
            self.autosave_requested = false;
            if let Err(error) = self.editor.start_autosave(ctx) {
                self.error = Some(format!(
                    "Autosave couldn’t start. Use Save All to retry. {error}"
                ));
            }
        }
    }

    // Immediate viewports share a root event loop. Keep an inactive window's
    // last presentation during a burst of input in another window. Always run
    // input, focus/close transitions, pending saves and explicit repaint requests.
    pub(crate) fn defer_inactive_frame(&mut self, ctx: &egui::Context) -> bool {
        let Some((last, rect, scale)) = self.last_frame else {
            return false;
        };
        if ctx.requested_repaint_last_pass()
            || rect != ctx.content_rect()
            || scale != ctx.pixels_per_point()
            || self.autosave_requested
            || self.close_after_state
            || self.project_operation_pending()
            || ctx.input(|i| {
                i.viewport().focused != Some(false)
                    || !i.events.is_empty()
                    || !i.viewport().events.is_empty()
                    || !i.raw.dropped_files.is_empty()
                    || !i.raw.hovered_files.is_empty()
                    || i.pointer.has_pointer()
            })
        {
            return false;
        }
        let Some(wait) = Duration::from_millis(125).checked_sub(last.elapsed()) else {
            return false;
        };
        // egui subtracts one predicted frame from delayed repaint requests.
        ctx.request_repaint_after(wait + ctx.input(|i| Duration::from_secs_f32(i.predicted_dt)));
        true
    }

    pub fn ui(&mut self, ctx: &egui::Context, artwork: &mut ArtworkCache) -> bool {
        self.last_frame = Some((Instant::now(), ctx.content_rect(), ctx.pixels_per_point()));
        self.poll_navigation_state(ctx);
        if std::mem::take(&mut self.reset_widths) {
            let viewport = ctx.viewport_id();
            ctx.data_mut(|data| {
                for kind in ["project", "cargo", "commit"] {
                    let id = egui::Id::new((viewport, "workspace-side-tool", kind));
                    data.remove::<egui::containers::panel::PanelState>(id);
                }
            });
        }
        self.sync_appearance(ctx);
        let palette = self.theme_settings.palette();
        self.editor.set_palette(palette);
        let (colors, style) =
            self.theme_style
                .resolve(ctx, self.theme_settings.scheme(), self.high_contrast);
        self.terminal.set_palette(colors);
        self.agent_menu.set_palette(colors);
        let closing = theme::with_workspace_style(ctx, colors, style, || {
            self.view_appearance.apply_style(ctx);
            if let Err(error) = self.editor.begin_open_frame() {
                self.error = Some(format!("Couldn’t open file. {error}"));
            }
            let closing = self.project_ui(ctx, artwork);
            if let Err(error) = self.editor.finish_open_frame(ctx) {
                self.error = Some(format!("Couldn’t open file. {error}"));
            }
            closing
        });
        if closing {
            self.editor_font.release(ctx);
        }
        #[cfg(target_os = "macos")]
        if !closing {
            self.sync_native_menu(ctx);
        }
        closing
    }

    fn sync_appearance(&mut self, ctx: &egui::Context) {
        let prefs = appearance_settings::preferences(ctx);
        if Arc::ptr_eq(&self.appearance, &prefs) {
            return;
        }
        let previous_display = self.editor.display_preferences();
        let previous_tabs = self.editor.tab_preferences();
        self.theme_settings.sync(prefs.theme);
        self.editor.set_display_preferences(prefs.editor);
        self.editor_font.sync(
            prefs.editor_font.as_deref(),
            previous_display.font_size,
            prefs.editor.font_size,
        );
        if let Some(dialog) = &mut self.preferences {
            dialog.sync_tabs(previous_tabs, self.editor.tab_preferences());
        }
        self.high_contrast = prefs.high_contrast;
        self.window_menu.chrome = prefs.chrome;
        self.view_appearance.sync_interface(&prefs.interface);
        self.appearance = prefs;
    }

    fn save_editor_display(&self, ctx: &egui::Context) {
        appearance_settings::edit(ctx, |prefs| {
            prefs.editor = self.editor.display_preferences()
        });
    }

    fn workspace_actions_available(&self) -> bool {
        self.trust.enabled
            && !self.editor.viewing_large_file()
            && !self.activity.open
            && !self.delivery.open
            && !self.recovery.reviewing()
            && !self.close_confirmation
            && !self.close_after_state
            && self.configuration.is_none()
            && !self.editor_settings_open()
            && self.project_image.is_none()
            && !self.language_tools.python_open()
            && !self.debugger.configuring()
            && !self.intelligence.rename_open()
            && !self.history.is_open()
            && !self.file_menu_open()
            && !self.edit_menu_open()
            && !self.refactor_menu_open()
            && !self.code_menu_open()
            && !self.window_menu_open()
            && !self.deployment_menu_open()
            && !self.agent_menu.modal_open()
            && !self.mcp_menu_open()
            && !self.tools_menu_open()
            && !self.run_menu_open()
            && !self.view_appearance_open()
            && !self.view_run_open()
            && !self.git.menu_open()
            && self.new_entry.is_none()
            && self.go_to_line.is_none()
            && !self.project_tools.modal_open()
            && !self.navigation_tools.modal_open()
            && !self.keymap.modal_open()
            && !self.intelligence.location_preview_open()
            && !self.editor.convenience_modal_open()
            && !self.editor.conflict_dialog_open()
            && !self.editor.has_close_confirmation()
    }

    fn project_ui(&mut self, ctx: &egui::Context, artwork: &mut ArtworkCache) -> bool {
        self.poll_saves(ctx);
        self.poll_trust(ctx);
        if self.close_after_state {
            return self.finish_project_close(ctx);
        }
        if let Some(error) = self.editor_font.poll(ctx) {
            self.error = Some(error);
        }
        self.editor
            .set_font_family(self.editor_font.active_family(ctx));
        self.recovery_ui(ctx);
        if !self.trust.enabled {
            return self.restricted_ui(ctx, artwork);
        }
        self.track_history(ctx);
        if !self.project_tools.busy() && !self.refactor_files_applying() {
            self.update_git_and_disk(ctx);
        }
        for task in &mut self.tasks {
            task.poll();
        }
        self.workflows.poll(ctx);
        self.poll_run_sessions(ctx);
        self.poll_developer_tools(ctx);
        self.editor.waiting_for_format = self.formatting_before_upload();
        self.resume_after_save(ctx);
        self.finish_test(ctx);
        self.poll_impact(ctx);
        if ctx.input(|i| i.viewport().focused != Some(false)) {
            self.search.watch_project(&self.project.root, ctx);
        } else {
            self.search.suspend_scan();
        }
        self.poll_language_tools(ctx);
        if self.debugger.poll(&mut self.editor, ctx) {
            self.dock = Some(Dock::Debug);
        }
        self.poll_task_restart(ctx);
        self.poll_auto_tests(ctx);
        if self.tasks.iter().any(Runner::is_running) {
            ctx.request_repaint_after(Duration::from_millis(45));
        }
        let terminal_focused = self.dock == Some(Dock::Terminal) && self.terminal.has_focus(ctx)
            || self.agent_menu.has_focus(ctx);
        let close = ctx.input(|input| input.viewport().close_requested())
            || (!self.editor_settings_open()
                && (!self.keymap.uses_alternate_shortcuts() || cfg!(target_os = "macos"))
                && shortcut_pressed(
                    ctx,
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::W,
                ));
        if close {
            if self.project_operation_pending() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.error =
                    Some("Wait for the project file operation to finish before closing.".into());
                self.project_tools_ui(ctx);
                self.file_menu_ui(ctx);
                self.tools_menu_ui(ctx);
                self.deployment_menu_ui(ctx);
                self.refactor_menu_ui(ctx);
                self.view_run_ui(ctx);
                self.project_image_dialog(ctx, artwork);
                return false;
            }
            if !self.needs_close_confirmation() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.close_after_state = true;
                self.begin_persisting_session();
                return self.finish_project_close(ctx);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_confirmation = true;
        }
        self.intelligence.poll(&mut self.editor, ctx);
        self.notifications.record(
            self.error.as_deref(),
            self.git.feedback(),
            &self.tasks,
            &self.runs,
        );
        if let Some(range) = self.intelligence.take_selection(&self.editor) {
            self.editor.apply_structural_selection(range);
        }
        self.sync_code_dock();
        let editing = self.workspace_actions_available();
        if (editing || self.navigation_tools.switcher_open()) && !self.search.open {
            self.navigation_shortcuts(ctx);
        }
        let editing = editing && !self.navigation_tools.modal_open();
        if editing && !self.search.open && !terminal_focused && !self.notebook_visible() {
            self.intelligence.completion_keys(ctx, &mut self.editor);
        }
        if editing && !self.search.open && !terminal_focused {
            self.history_mouse_buttons(ctx);
        }
        self.keymap_shortcuts(ctx, editing, terminal_focused);
        let editing = editing
            && !self.search.open
            && !self.editor_settings_open()
            && self.go_to_line.is_none()
            && !self.project_tools.modal_open()
            && !self.keymap.modal_open()
            && !self.navigation_tools.modal_open()
            && !self.editor.convenience_modal_open()
            && !self.editor.conflict_dialog_open();
        if editing
            && !terminal_focused
            && shortcut_pressed(ctx, egui::Modifiers::COMMAND, egui::Key::O)
        {
            crate::app::show_projects(ctx);
        }
        #[cfg(target_os = "macos")]
        self.run_native_menu_selection(ctx, editing);
        if let Some(dock) = self.dock {
            self.last_tool = Some(dock);
        }
        let clean_layout = self.view_appearance.clean_layout();
        let show_toolbar = self.window_menu.toolbar() && !clean_layout;
        let window_controls_space = if cfg!(target_os = "macos")
            && ctx.input(|input| input.viewport().fullscreen != Some(true))
        {
            76.0 / ctx.zoom_factor()
        } else {
            0.0
        };
        ctx.layer_painter(egui::LayerId::background()).rect_filled(
            ctx.content_rect(),
            0,
            theme::colors(ctx).header,
        );
        self.editor.toolbar_path = false;
        self.editor.tab_history = !show_toolbar || !self.window_menu.classic();
        if show_toolbar {
            self.toolbar(ctx, artwork, window_controls_space);
        }
        #[cfg(not(target_os = "macos"))]
        self.workspace_menu_bar(ctx, editing, 0.0);
        #[cfg(target_os = "macos")]
        {
            let toolbar_bottom = ctx.available_rect().top();
            let menu_inset = if show_toolbar {
                0.0
            } else {
                window_controls_space
            };
            let bottom = if !native_menu::installed() {
                self.workspace_menu_bar(ctx, editing, menu_inset);
                if show_toolbar {
                    toolbar_bottom
                } else {
                    ctx.available_rect().top()
                }
            } else {
                if menu_inset > 0.0 {
                    egui::TopBottomPanel::top("workspace-titlebar")
                        .exact_height(28.0 / ctx.zoom_factor())
                        .frame(egui::Frame::new().fill(ctx.style().visuals.window_fill))
                        .show(ctx, |ui| {
                            let rect = ui.max_rect();
                            let rect = rect.with_min_x(rect.left() + menu_inset);
                            if ui
                                .interact(rect, ui.id().with("drag"), egui::Sense::drag())
                                .drag_started()
                            {
                                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            }
                        });
                }
                ctx.available_rect().top()
            };
            let center = (ctx.content_rect().top() + bottom) / 2.0 - ctx.viewport_rect().top();
            self.window_controls
                .center_vertically(f64::from(center * ctx.zoom_factor()));
        }
        if !clean_layout {
            self.workspace_navigation_bar(ctx);
        }
        let editing = editing
            && !self.editor_settings_open()
            && !self.git.menu_open()
            && !self.file_menu_open()
            && !self.edit_menu_open()
            && !self.refactor_menu_open()
            && !self.code_menu_open()
            && !self.window_menu_open()
            && !self.deployment_menu_open()
            && !self.agent_menu.modal_open()
            && !self.mcp_menu_open()
            && !self.tools_menu_open()
            && !self.run_menu_open()
            && !self.view_appearance_open()
            && !self.view_run_open();
        self.sync_code_dock();
        let status_visible = self.window_menu.status() && !clean_layout;
        if status_visible {
            self.status_bar(ctx);
        }
        if !clean_layout && self.focus_layout.is_none() && self.window_menu.rail() {
            self.tool_rail(ctx);
        }
        if self.dock != Some(Dock::Terminal) || !editing || self.history.is_open() {
            self.terminal.blur(ctx);
        }
        if !clean_layout {
            self.bottom_dock(ctx, editing && !self.history.is_open());
            if self.commit_sidebar_visible() {
                self.commit_sidebar(ctx);
            } else if self.show_project {
                self.files(ctx, artwork);
            }
            self.cargo_panel(ctx);
        }
        self.view_appearance_ui(ctx);
        self.view_tools_ui(ctx);
        self.view_run_ui(ctx);
        self.edit(ctx, editing && !terminal_focused && !self.search.open);
        if !self.close_confirmation {
            self.search_dialog(ctx);
            self.line_dialog(ctx);
            self.search_tools_ui(ctx);
            self.project_tools_ui(ctx);
            self.navigation_tools_ui(ctx);
            self.run_menu_ui(ctx);
            self.tools_menu_ui(ctx);
            self.deployment_menu_ui(ctx);
            self.mcp_menu_ui(ctx);
            self.agent_menu_ui(ctx);
            self.window_menu_ui(ctx);
            self.code_menu_ui(ctx);
            self.refactor_menu_ui(ctx);
            self.edit_menu_ui(ctx);
            self.file_menu_ui(ctx);
            let git_was_open = self.git.menu_open();
            self.git.menu_ui(ctx, self.editor.has_dirty());
            if git_was_open && !self.git.menu_open() {
                self.editor.focus();
            }
            self.preferences_ui(ctx);
            self.getting_started_ui(ctx);
            self.intelligence
                .location_preview_ui(ctx, &mut self.editor, &self.project.root);
            if let Some((rerun, usages)) = self.intelligence.take_pinned_usages()
                && (!rerun || self.search.showing_usage_results())
            {
                self.search.pin_usages("Usages".into(), usages);
                self.dock = Some(Dock::Find);
                ctx.request_repaint();
            }
        }
        self.intelligence.rename_dialog(ctx, &self.editor);
        self.config_dialog(ctx);
        self.project_image_dialog(ctx, artwork);
        if !std::mem::take(&mut self.inline_creation) {
            self.new_entry_dialog(ctx);
        }
        self.python_dialog(ctx);
        if self.trust.grants.tasks {
            self.debugger.configuration_ui(
                ctx,
                &self.project.root,
                &self.project.python,
                &mut self.editor,
            );
        } else if self.debugger.configuring() {
            self.debugger.block_configuration();
            self.error = Some("Debug tasks disabled by Project Trust.".into());
        }
        self.activity_ui(ctx);
        self.delivery_ui(ctx);
        self.history_dialog(ctx);
        let close = self.close_dialog(ctx);
        self.git.show_toasts(ctx, status_visible);
        self.editor.capture_clipboard_output(ctx);
        self.track_history(ctx);
        if self.after_save.is_some() && !self.launch_save_started {
            ctx.request_repaint();
        }
        if close {
            self.close_after_state = true;
            self.begin_persisting_session();
            return self.session_persisted(ctx);
        }
        false
    }

    fn finish_project_close(&mut self, ctx: &egui::Context) -> bool {
        if self.session_persisted(ctx) {
            return true;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::colors(ctx).canvas))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Saving workspace session…");
                });
            });
        false
    }

    fn history_mouse_buttons(&mut self, ctx: &egui::Context) {
        let action = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Extra1,
                    pressed: false,
                    ..
                } => Some(WorkspaceAction::NavigateBack),
                egui::Event::PointerButton {
                    button: egui::PointerButton::Extra2,
                    pressed: false,
                    ..
                } => Some(WorkspaceAction::NavigateForward),
                _ => None,
            })
        });
        if let Some(action) = action.filter(|&action| self.action_enabled(action)) {
            self.run_action(action, ctx);
        }
    }

    fn update_git_and_disk(&mut self, ctx: &egui::Context) {
        self.git.allow_checks = self.trust.enabled && self.trust.grants.tasks;
        let git = self.git.poll(ctx);
        let now = Instant::now();
        if git.worktree || now >= self.next_disk_check {
            let editor_reloaded = self.editor.refresh_from_disk(git.worktree);
            if git.worktree || editor_reloaded {
                self.tree.refresh();
                self.editor.invalidate_diff();
            }
            self.next_disk_check = now + Duration::from_secs(2);
        }
        if git.needs_attention {
            self.show_dock(Dock::Commit);
        }
        if git.head {
            self.editor.invalidate_diff();
        }
        if !self.editor.documents().is_empty() {
            ctx.request_repaint_after(self.next_disk_check.saturating_duration_since(now));
        }
        self.editor
            .poll_diff(&self.project.root, self.git.branch().is_some(), ctx);
    }

    fn track_history(&mut self, ctx: &egui::Context) {
        for document in self.editor.documents() {
            self.history.track(
                &document.path,
                document.revision,
                document.saved_revision,
                document.saved_text(),
                &document.text,
            );
        }
        self.history.poll(ctx);
    }

    fn history_dialog(&mut self, ctx: &egui::Context) {
        let revision = self.history.ui(ctx, |path| {
            self.editor
                .documents()
                .iter()
                .find(|doc| doc.path == path)
                .map(|doc| doc.text.as_str())
        });
        if let Some(revision) = revision {
            let result = if let Some(expected) = revision.expected {
                self.editor
                    .stage_changes(
                        &self.project.root,
                        vec![revision.path.clone()],
                        |_, current| {
                            if current != expected {
                                return Err(io::Error::other(
                                    "The file changed. Review the revision again.",
                                ));
                            }
                            Ok(revision.text.clone())
                        },
                    )
                    .map(|_| ())
            } else {
                self.editor
                    .restore_revision(&self.project.root, &revision.path, revision.text)
            };
            if self
                .record_error("Couldn’t restore revision", result)
                .is_some()
            {
                self.tree.refresh();
                self.tree.reveal(&self.project.root, &revision.path);
                self.git.refresh();
            }
        }
    }

    fn start_debug(&mut self, ctx: &egui::Context) {
        self.debug_project_configuration(self.selected_config, ctx);
    }

    fn open_task_configurations(&mut self) {
        self.configuration = Some(ConfigDialog::new(
            &self.project.configs,
            &self.project.workflows,
            self.selected_config,
            self.project.config_stamp.clone(),
        ));
    }

    fn project_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, artwork: &mut ArtworkCache) {
        let max_title_width = (ui.available_width() - 584.0).clamp(48.0, 146.0);
        let popup_id = ui.make_persistent_id("workspace-project-menu");
        let open = egui::Popup::is_id_open(ctx, popup_id);
        let identity = egui::Frame::new()
            .fill(if open {
                ui.visuals().widgets.hovered.bg_fill
            } else {
                ui.visuals().code_bg_color
            })
            .inner_margin(egui::Margin::symmetric(theme::PANEL_INSET, 3))
            .corner_radius(4)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    artwork.badge(ui, &self.project.root, &self.project.name, 22.0);
                    ui.scope(|ui| {
                        ui.set_max_width(max_title_width);
                        ui.add(
                            egui::Label::new(RichText::new(&self.project.name).strong()).truncate(),
                        );
                    });
                    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 12.0), egui::Sense::hover());
                    let center = rect.center();
                    ui.painter().add(egui::Shape::line(
                        vec![
                            center + vec2(-3.0, -1.5),
                            center + vec2(0.0, 1.5),
                            center + vec2(3.0, -1.5),
                        ],
                        Stroke::new(1.2_f32, ui.visuals().weak_text_color()),
                    ));
                });
            })
            .response
            .interact(egui::Sense::click());
        identity.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!("Project menu for {}", self.project.name),
            )
        });
        if identity.hovered() || identity.has_focus() {
            ui.painter().rect_stroke(
                identity.rect,
                4,
                Stroke::new(1.0_f32, ui.visuals().window_stroke.color),
                egui::StrokeKind::Inside,
            );
        }
        let identity = identity.on_hover_text(self.project.root.display().to_string());
        theme::menu(&identity)
            .id(popup_id)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if ui.button("Open Projects…").clicked() {
                    app::show_projects(ctx);
                    ui.close();
                }
                self.recent_projects_menu(ui);
                if ui.button("Find File…").clicked() {
                    self.find_file(ctx);
                    ui.close();
                }
                if self.trust.enabled && ui.button("Project Image…").clicked() {
                    self.project_image = Some(artwork::Dialog::new(
                        ctx,
                        &self.project.root,
                        &self.project.name,
                    ));
                    ui.close();
                }
                if self.trust.enabled && ui.button("Python Interpreter…").clicked() {
                    self.open_python_dialog();
                    ui.close();
                }
                if ui.button("Local History…").clicked() {
                    self.history.open(self.editor.active_path());
                    ui.close();
                }
                if self.trust.enabled {
                    theme::menu_button(ui, "Project Actions", |ui| {
                        self.workspace_action_menu(
                            ui,
                            &project_tools::Action::ITEMS.map(|(name, key, action)| {
                                (name, key, WorkspaceAction::ProjectTool(action))
                            }),
                        );
                    });
                }
                ui.separator();
                if ui
                    .add_enabled(
                        self.editor.active_path().is_some(),
                        egui::Button::new("Save File"),
                    )
                    .clicked()
                {
                    let result = self.save_with_tools(ctx, false);
                    self.record_error("Couldn’t save file", result);
                    ui.close();
                }
                if ui
                    .add_enabled(self.editor.has_dirty(), egui::Button::new("Save All"))
                    .clicked()
                {
                    let result = self.save_with_tools(ctx, true);
                    self.record_error("Couldn’t save all files", result);
                    ui.close();
                }
            });
    }

    fn recent_projects_menu(&self, ui: &mut egui::Ui) {
        let recents = app::recent_projects(ui.ctx());
        let projects = recents.iter().filter(|path| **path != self.project.root);
        if projects.clone().next().is_none() {
            return;
        }

        ui.separator();
        ui.label(RichText::new("Recent Projects").small().weak());
        // Leave room for the rest of the menu in a minimum-height project window.
        let max_height =
            (ui.ctx().content_rect().height() - 390.0).clamp(theme::CONTROL_HEIGHT, 156.0);
        egui::ScrollArea::vertical()
            .id_salt("recent-project-windows")
            .max_height(max_height)
            .show(ui, |ui| {
                ui.set_width(340.0);
                let home = dirs::home_dir();
                let title = egui::TextFormat::simple(
                    egui::TextStyle::Button.resolve(ui.style()),
                    egui::Color32::PLACEHOLDER,
                );
                let detail = egui::TextFormat::simple(
                    egui::TextStyle::Small.resolve(ui.style()),
                    theme::colors(ui.ctx()).muted,
                );
                for path in projects {
                    let name = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy();
                    let mut label = egui::text::LayoutJob::default();
                    label.append(&format!("{name}\n"), 0.0, title.clone());
                    label.append(
                        &app::recent_project_path(path, home.as_deref()),
                        0.0,
                        detail.clone(),
                    );
                    if ui
                        .add(egui::Button::new(label).wrap())
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        app::request_project(
                            ui.ctx(),
                            ProjectRequest::OpenRecent {
                                path: path.clone(),
                                source: ui.ctx().viewport_id(),
                            },
                        );
                        ui.close();
                    }
                }
            });
        ui.separator();
    }

    fn workspace_action_menu(
        &mut self,
        ui: &mut egui::Ui,
        actions: &[(&str, &str, WorkspaceAction)],
    ) {
        for &(name, shortcut, action) in actions {
            if ui
                .add_enabled(
                    self.action_enabled(action),
                    icons::button(menus::action_icon(name, action), name).style(|button| {
                        button.shortcut_text(self.keymap.shortcut_label(name, shortcut))
                    }),
                )
                .clicked()
            {
                self.run_action(action, ui.ctx());
                ui.close();
            }
        }
    }

    fn command_specs() -> Vec<(&'static str, &'static str, WorkspaceAction)> {
        DebugCommand::ITEMS
            .iter()
            .map(|&(name, key, command)| (name, key, WorkspaceAction::Debugger(command)))
            .chain(EDITOR_ACTIONS)
            .chain(
                file_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::FileMenu(action))),
            )
            .chain(
                edit_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::EditMenu(action))),
            )
            .chain(
                code_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::CodeMenu(action))),
            )
            .chain(
                refactor_menu::Action::commands()
                    .map(|(name, action)| (name, "", WorkspaceAction::RefactorMenu(action))),
            )
            .chain(
                window_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::WindowMenu(action))),
            )
            .chain(
                run_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::RunMenu(action))),
            )
            .chain(
                agent_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::AgentMenu(action))),
            )
            .chain(
                dock_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::DockMenu(action))),
            )
            .chain(
                mcp_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::McpMenu(action))),
            )
            .chain(
                deployment_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::DeploymentMenu(action))),
            )
            .chain(
                view_appearance::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::ViewAppearance(action))),
            )
            .chain(
                view_run::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::ViewRun(action))),
            )
            .chain(
                view_tools::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::ViewTools(action))),
            )
            .chain(
                tools_menu::Action::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::ToolsMenu(action))),
            )
            .chain(menus::Action::ITEMS)
            .chain(
                GitMenuAction::ITEMS
                    .iter()
                    .map(|&(name, action)| (name, "", WorkspaceAction::GitMenu(action))),
            )
            .chain(NAVIGATION)
            .chain([("New Project Entry…", "", WorkspaceAction::NewProjectEntry)])
            .chain(
                CodeAction::ITEMS
                    .into_iter()
                    .map(|(name, shortcut, action)| {
                        (name, shortcut, WorkspaceAction::Code(action))
                    }),
            )
            .chain(dev_tools::ACTIONS)
            .chain(
                EditorCommand::ITEMS
                    .iter()
                    .map(|&(name, key, action)| (name, key, WorkspaceAction::Editor(action))),
            )
            .chain(
                crate::editor::EditorAction::ITEMS
                    .iter()
                    .map(|&(name, key, action)| (name, key, WorkspaceAction::EditorTool(action))),
            )
            .chain(
                project_tools::Action::ITEMS
                    .map(|(name, key, action)| (name, key, WorkspaceAction::ProjectTool(action))),
            )
            .chain(
                navigation_tools::Action::ITEMS
                    .map(|(name, key, action)| (name, key, WorkspaceAction::Navigation(action))),
            )
            .chain(search_tools::ACTIONS.iter().copied())
            .chain([
                ("Distraction-Free View", "", WorkspaceAction::FocusLayout),
                ("Restore Layout", "", WorkspaceAction::RestoreLayout),
                ("Toggle High Contrast", "", WorkspaceAction::ToggleContrast),
                (
                    "Increase Tool Window Height",
                    "Cmd/Ctrl+Alt+Up",
                    WorkspaceAction::ResizeDock(1),
                ),
                (
                    "Decrease Tool Window Height",
                    "Cmd/Ctrl+Alt+Down",
                    WorkspaceAction::ResizeDock(-1),
                ),
                (
                    "Toggle Find Results",
                    "",
                    WorkspaceAction::ToggleDock(Dock::Find),
                ),
                ("Toggle Structure", "", WorkspaceAction::ToggleStructure),
                (
                    "Toggle Run Output",
                    RUN_SHORTCUT,
                    WorkspaceAction::ToggleOutput,
                ),
                (
                    "Hide Active Tool Window",
                    "Shift+Escape",
                    WorkspaceAction::HideActiveTool,
                ),
                (
                    "Hide or Restore Tool Windows",
                    "",
                    WorkspaceAction::ToggleToolWindows,
                ),
                (
                    "Focus Last Tool Window",
                    "",
                    WorkspaceAction::LastToolWindow,
                ),
                ("Save File", "Cmd/Ctrl+S", WorkspaceAction::Save),
                ("Save All", "Cmd/Ctrl+Shift+S", WorkspaceAction::SaveAll),
                (
                    "Toggle Project Pane",
                    PROJECT_SHORTCUT,
                    WorkspaceAction::ToggleProject,
                ),
                (
                    "Toggle Problems",
                    PROBLEMS_SHORTCUT,
                    WorkspaceAction::ToggleDock(Dock::Code),
                ),
                ("Toggle Git", "", WorkspaceAction::ToggleDock(Dock::Git)),
                (
                    "Toggle Terminal",
                    "Alt+F12",
                    WorkspaceAction::ToggleDock(Dock::Terminal),
                ),
                (
                    "Code Review & CI…",
                    "",
                    WorkspaceAction::Delivery(delivery::Page::Reviews, None),
                ),
                (
                    "CircleCI Pipelines…",
                    "",
                    WorkspaceAction::Delivery(
                        delivery::Page::CI,
                        Some(delivery::Provider::CircleCI),
                    ),
                ),
                (
                    "Manage GitHub Accounts…",
                    "",
                    WorkspaceAction::Delivery(
                        delivery::Page::Accounts,
                        Some(delivery::Provider::GitHub),
                    ),
                ),
                (
                    "Manage GitLab Accounts…",
                    "",
                    WorkspaceAction::Delivery(
                        delivery::Page::Accounts,
                        Some(delivery::Provider::GitLab),
                    ),
                ),
                (
                    "Manage Bitbucket Accounts…",
                    "",
                    WorkspaceAction::Delivery(
                        delivery::Page::Accounts,
                        Some(delivery::Provider::Bitbucket),
                    ),
                ),
                ("Activity Monitor…", "", WorkspaceAction::Activity(false)),
                (
                    "Collect Troubleshooting Information",
                    "",
                    WorkspaceAction::Activity(true),
                ),
                ("Run Affected Tests", "", WorkspaceAction::RunAffected),
                ("Refresh Project", "", WorkspaceAction::RefreshProject),
                (
                    "Undo Last Multi-File Text Edit",
                    "",
                    WorkspaceAction::UndoBatch,
                ),
                (
                    "Settings Profiles…",
                    "",
                    WorkspaceAction::SettingsPage(preferences::Page::Profiles),
                ),
                (
                    "Project Trust…",
                    "",
                    WorkspaceAction::SettingsPage(preferences::Page::Trust),
                ),
                (
                    "Project Health",
                    "",
                    WorkspaceAction::SettingsPage(preferences::Page::Health),
                ),
                (
                    "Notification History",
                    "",
                    WorkspaceAction::SettingsPage(preferences::Page::Notifications),
                ),
                ("Rebuild Project Index", "", WorkspaceAction::RebuildIndex),
                (
                    "Inspection Settings",
                    "",
                    WorkspaceAction::SettingsPage(preferences::Page::Inspections),
                ),
                (
                    "Toggle Developer Tools",
                    "",
                    WorkspaceAction::ToggleDock(Dock::Developer),
                ),
                ("Run", "Shift+F10", WorkspaceAction::RunSelected),
                (
                    "Restart Running Configuration",
                    "",
                    WorkspaceAction::RestartConfiguration,
                ),
                ("Stop", "", WorkspaceAction::Stop),
                (
                    "Commit Changes…",
                    "Cmd/Ctrl+K",
                    WorkspaceAction::Git(GitShortcut::Commit),
                ),
                (
                    "Activate Commit Tool Window",
                    COMMIT_SHORTCUT,
                    WorkspaceAction::ToggleDock(Dock::Commit),
                ),
                (
                    "Update Project from Git…",
                    "",
                    WorkspaceAction::Git(GitShortcut::Pull),
                ),
                ("Push Branch…", "", WorkspaceAction::Git(GitShortcut::Push)),
                ("Fetch Git", "", WorkspaceAction::Git(GitShortcut::Fetch)),
                ("Build Project", "", WorkspaceAction::Run(RunKind::Build)),
                ("Run Tests", "", WorkspaceAction::Run(RunKind::Test)),
                (
                    "Debug Selected Configuration",
                    "Shift+F9",
                    WorkspaceAction::Debug,
                ),
                ("Debug Target…", "", WorkspaceAction::DebugTarget),
                (
                    "Toggle Breakpoint",
                    "Cmd/Ctrl+F8",
                    WorkspaceAction::Breakpoint,
                ),
                (
                    "Toggle Debug",
                    DEBUG_SHORTCUT,
                    WorkspaceAction::ToggleDock(Dock::Debug),
                ),
            ])
            .collect()
    }

    fn search_dialog(&mut self, ctx: &egui::Context) {
        if !self.search.open {
            return;
        }
        let commands = Self::command_specs()
            .into_iter()
            .map(|(name, shortcut, action)| Command {
                name,
                shortcut: self.keymap.shortcut_label(name, shortcut),
                enabled: self.action_enabled(action),
                disabled_reason: self.action_unavailable_reason(action),
                action,
            })
            .collect::<Vec<_>>();
        let choice = self.search.ui(
            ctx,
            &self.project.root,
            self.tree.show_hidden(),
            self.tree.file_visibility(&self.project.root, ctx),
            &mut self.editor,
            &commands,
        );
        match choice {
            Some(Choice::Open(path, span)) => self.open_search_result(&path, span),
            Some(Choice::OpenRight(path, span)) => {
                let result = self.editor.open_right(&path, span);
                self.record_error("Couldn’t open in right split", result);
            }
            Some(Choice::Reveal(path)) => {
                self.show_project = true;
                self.language_tools.hide_cargo();
                self.tree.reveal(&self.project.root, &path);
                ctx.request_repaint();
            }
            Some(Choice::Pin) => {
                self.dock = Some(Dock::Find);
                ctx.request_repaint();
            }
            Some(Choice::InspectGit(reference)) => {
                self.dock = Some(Dock::Git);
                self.git.reveal_reference(&reference);
                ctx.request_repaint();
            }
            Some(Choice::Run(action, name)) => {
                self.search.actions.record(name);
                if !matches!(
                    action,
                    WorkspaceAction::Preferences
                        | WorkspaceAction::EditorTheme
                        | WorkspaceAction::EditorFont
                ) {
                    self.editor.focus();
                }
                self.run_action(action, ctx);
            }
            None if !self.search.open => {
                self.editor.focus();
                ctx.request_repaint();
            }
            None => (),
        }
        let query = self.search.dependency_query().map(str::to_owned);
        if let Some(message) =
            self.intelligence
                .update_workspace_symbols(query.as_deref(), &self.editor, ctx)
            && let Some(query) = &query
        {
            self.search.dependency_unavailable(query, message);
        }
        if let Some((query, symbols)) = self.intelligence.take_workspace_symbols() {
            let symbols = symbols
                .into_iter()
                .filter(|(path, _, _)| {
                    !path.starts_with(&self.project.root)
                        || path.components().any(|part| {
                            matches!(
                                part.as_os_str().to_str(),
                                Some(
                                    "node_modules"
                                        | "vendor"
                                        | ".venv"
                                        | "site-packages"
                                        | "target"
                                )
                            )
                        })
                })
                .collect();
            self.search.supply_dependency_symbols(&query, symbols);
        }
    }

    fn open_search_result(&mut self, path: &Path, span: Option<Span>) {
        let result = if let Some(span) = span {
            self.editor.jump_to(path, span)
        } else {
            self.editor.open(path)
        };
        self.record_error("Couldn’t open search result", result);
    }

    fn search_gesture(&mut self, ctx: &egui::Context) {
        if !self.editor_settings_open() {
            self.run_action(WorkspaceAction::Search(Scope::All, false), ctx);
        }
    }

    fn run_gesture(&mut self, ctx: &egui::Context) {
        if self.editor_settings_open() {
            return;
        }
        self.search.close();
        self.run_action(
            WorkspaceAction::ProjectTool(project_tools::Action::RunAnything),
            ctx,
        );
    }

    fn editor_settings_open(&self) -> bool {
        self.preferences.is_some() || self.getting_started
    }

    fn action_enabled(&self, action: WorkspaceAction) -> bool {
        match action {
            WorkspaceAction::EditorFont => !self.navigation_tools.restoring(),
            WorkspaceAction::UndoBatch => self.editor.has_batch_undo(),
            WorkspaceAction::RunMenu(action) => self.run_menu_enabled(action),
            WorkspaceAction::ToolsMenu(action) => self.tools_menu_enabled(action),
            WorkspaceAction::ViewAppearance(action) => self.view_appearance_enabled(action),
            WorkspaceAction::ViewRun(action) => self.view_run_enabled(action),
            WorkspaceAction::ViewTools(action) => self.view_tools_enabled(action),
            WorkspaceAction::McpMenu(action) => self.mcp_menu_enabled(action),
            WorkspaceAction::DockMenu(action) => self.dock_menu_enabled(action),
            WorkspaceAction::DeploymentMenu(action) => self.deployment_menu_enabled(action),
            WorkspaceAction::WindowMenu(action) => self.window_menu_enabled(action),
            WorkspaceAction::CodeMenu(action) => self.code_menu_enabled(action),
            WorkspaceAction::RefactorMenu(action) => self.refactor_menu_enabled(action),
            WorkspaceAction::EditMenu(action) => self.edit_menu_enabled(action),
            WorkspaceAction::FileMenu(action) => self.file_menu_enabled(action),
            WorkspaceAction::Menu(action) => self.menu_action_enabled(action),
            WorkspaceAction::Unsplit => self.editor.is_split(),
            WorkspaceAction::NavigateBack => self.editor.can_navigate_back(),
            WorkspaceAction::NavigateForward => self.editor.can_navigate_forward(),
            WorkspaceAction::GoToLine
            | WorkspaceAction::CloseTab
            | WorkspaceAction::Split(_)
            | WorkspaceAction::Save
            | WorkspaceAction::Editor(_) => self.editor.active_path().is_some(),
            WorkspaceAction::SaveAll => self.editor.has_dirty(),
            WorkspaceAction::Run(kind) => self.index_for(kind).is_some(),
            WorkspaceAction::RunSelected => {
                self.project.configs.get(self.selected_config).is_some()
            }
            WorkspaceAction::RestartConfiguration => self.restart_command_target().is_some(),
            WorkspaceAction::Debug | WorkspaceAction::DebugTarget => !self.debugger.active(),
            WorkspaceAction::Debugger(command) => self.debugger.command_enabled(command),
            WorkspaceAction::Stop => self.can_stop_active_task(),
            WorkspaceAction::Git(action) => {
                self.git.shortcut_enabled(action, self.editor.has_dirty())
            }
            WorkspaceAction::GitMenu(action) => self.git.menu_enabled(
                action,
                self.editor.has_dirty(),
                self.editor.active_path(),
                action.needs_selection() && self.editor.has_primary_selection(),
            ),
            WorkspaceAction::Developer(action) => self.developer_enabled(action),
            WorkspaceAction::ProjectTool(action) => self.project_tools_enabled(action),
            WorkspaceAction::Navigation(action) => self.navigation_enabled(action),
            WorkspaceAction::SearchTool(action) => self.search_tool_enabled(action),
            WorkspaceAction::EditorTool(action) => self.editor.action_available(action),
            WorkspaceAction::ResizeDock(_) => self.dock.is_some(),
            WorkspaceAction::LastToolWindow => self.last_tool.is_some(),
            WorkspaceAction::HideActiveTool => {
                self.dock.is_some() || self.show_project || self.language_tools.cargo_visible()
            }
            WorkspaceAction::ToggleStructure => self.editor.active_path().is_some(),
            WorkspaceAction::Breakpoint => self.editor.active_path().is_some(),
            WorkspaceAction::Code(CodeAction::Format) if self.has_configured_formatter() => true,
            WorkspaceAction::Code(action) => {
                self.intelligence.supports_action(action, &self.editor)
            }
            _ => true,
        }
    }

    fn run_action(&mut self, action: WorkspaceAction, ctx: &egui::Context) {
        self.keymap.record(action);
        match action {
            WorkspaceAction::RunAffected => self.run_affected(ctx),
            WorkspaceAction::Activity(report) => {
                self.activity.open = true;
                self.activity.report = report.then(|| self.diagnostics());
            }
            WorkspaceAction::Delivery(page, provider) => self.open_delivery(page, provider),
            WorkspaceAction::RunMenu(action) => self.run_run_menu(action, ctx),
            WorkspaceAction::ToolsMenu(action) => self.run_tools_menu(action, ctx),
            WorkspaceAction::ViewAppearance(action) => self.run_view_appearance(action, ctx),
            WorkspaceAction::ViewRun(action) => self.run_view_run(action, ctx),
            WorkspaceAction::ViewTools(action) => {
                self.view_run.hide_inspector();
                self.run_view_tools(action, ctx);
            }

            WorkspaceAction::McpMenu(action) => self.run_mcp_menu(action, ctx),
            WorkspaceAction::DockMenu(action) => self.run_dock_menu(action, ctx),
            WorkspaceAction::AgentMenu(action) => self.run_agent_menu(action, ctx),
            WorkspaceAction::DeploymentMenu(action) => self.run_deployment_menu(action, ctx),
            WorkspaceAction::WindowMenu(action) => self.run_window_menu(action, ctx),
            WorkspaceAction::CodeMenu(action) => self.run_code_menu(action, ctx),
            WorkspaceAction::RefactorMenu(action) => self.run_refactor_menu(action, ctx),
            WorkspaceAction::EditMenu(action) => self.run_edit_menu(action, ctx),
            WorkspaceAction::FileMenu(action) => self.run_file_menu(action, ctx),
            WorkspaceAction::Menu(action) => self.run_menu_action(action, ctx),
            WorkspaceAction::Search(scope, replace) => {
                let seed = if scope == Scope::Text && !self.search.open {
                    self.editor.selected_text()
                } else {
                    None
                };
                self.search.show(scope, replace, seed);
                self.search.toolbar_search = scope == Scope::All
                    && self.window_menu.toolbar()
                    && !self.view_appearance.clean_layout();
            }
            WorkspaceAction::GoToLine => self.open_line_dialog(),
            WorkspaceAction::NavigateBack | WorkspaceAction::NavigateForward => {
                let result = self
                    .editor
                    .navigate(matches!(action, WorkspaceAction::NavigateForward));
                self.record_error("Couldn’t open navigation location", result);
            }
            WorkspaceAction::Editor(EditorCommand::ExpandSelection)
                if self
                    .intelligence
                    .supports_action(CodeAction::ExpandSelection, &self.editor) =>
            {
                self.intelligence.run_action(
                    CodeAction::ExpandSelection,
                    &mut self.editor,
                    &self.project.root,
                );
            }
            WorkspaceAction::Editor(command) => self.editor.command(command),
            WorkspaceAction::EditorTool(action) => {
                let display = self.editor.display_preferences();
                let result = self.editor.perform(action, ctx);
                if display != self.editor.display_preferences() {
                    self.save_editor_display(ctx);
                }
                self.record_error("Couldn’t perform editor action", result);
            }
            WorkspaceAction::ProjectTool(action) => self.run_project_tool(action, ctx),
            WorkspaceAction::Navigation(action) => self.run_navigation(action, ctx),
            WorkspaceAction::SearchTool(action) => self.search_tool_action(action, ctx),
            WorkspaceAction::FocusLayout => {
                if self.focus_layout.is_none() {
                    self.focus_layout = Some((self.show_project, self.dock));
                    self.show_project = false;
                    self.language_tools.hide_cargo();
                    self.hide_dock();
                }
            }
            WorkspaceAction::RestoreLayout => {
                let (show, dock) = self.focus_layout.take().unwrap_or((true, None));
                self.show_project = show;
                self.dock = dock;
                self.editor.focus();
            }
            WorkspaceAction::ToggleContrast => {
                self.high_contrast = !self.high_contrast;
                appearance_settings::edit(ctx, |prefs| prefs.high_contrast = self.high_contrast);
            }

            WorkspaceAction::Preferences | WorkspaceAction::EditorTheme => {
                self.open_preferences(preferences::Page::Appearance, ctx);
            }
            WorkspaceAction::EditorFont => self.open_preferences(preferences::Page::Font, ctx),
            WorkspaceAction::ResizeDock(step) => {
                self.resize_dock_to =
                    Some(self.dock_height.unwrap_or(245.0) + f32::from(step) * 28.0);
            }
            WorkspaceAction::CloseTab => self.editor.close_active_tab(),
            WorkspaceAction::Split(split) => self.editor.split(split),
            WorkspaceAction::Unsplit => self.editor.unsplit(),
            WorkspaceAction::Code(CodeAction::Format) => self.reformat_file(),
            WorkspaceAction::Code(action) => {
                self.intelligence
                    .run_action(action, &mut self.editor, &self.project.root)
            }
            WorkspaceAction::Save => {
                let result = self.save_with_tools(ctx, false);
                self.record_error("Couldn’t save file", result);
            }
            WorkspaceAction::SaveAll => {
                let result = self.save_with_tools(ctx, true);
                self.record_error("Couldn’t save all files", result);
            }
            WorkspaceAction::ToggleProject => {
                if self.commit_sidebar_visible() {
                    self.toggle_project();
                } else if self.keymap.uses_alternate_shortcuts()
                    && (!self.show_project || !self.tree.has_focus())
                {
                    self.show_project = true;
                    self.language_tools.hide_cargo();
                    self.tree.focus_tree();
                } else {
                    self.toggle_project();
                }
            }
            WorkspaceAction::NewProjectEntry => {
                let parent = self.tree.creation_parent(&self.project.root).to_owned();
                let mut entry = NewEntry::new(parent, false);
                entry.choose_kind = true;
                self.new_entry = Some(entry);
            }
            WorkspaceAction::ToggleDock(Dock::Code) => self.toggle_problems(),
            WorkspaceAction::ToggleDock(Dock::Git) => self.toggle_git(),
            WorkspaceAction::ToggleDock(Dock::Commit) => self.toggle_commit_tool(ctx),
            WorkspaceAction::ToggleDock(dock) => self.toggle_dock(dock),
            WorkspaceAction::ToggleStructure => {
                if self.dock == Some(Dock::Code)
                    && self.intelligence.panel_title() == Some("File Structure")
                {
                    self.hide_dock();
                } else {
                    self.intelligence.run_action(
                        CodeAction::Outline,
                        &mut self.editor,
                        &self.project.root,
                    );
                }
            }
            WorkspaceAction::ToggleOutput => self.toggle_output(RunKind::Run),
            WorkspaceAction::HideActiveTool => {
                if self.dock.is_some() {
                    self.hide_dock();
                } else {
                    self.show_project = false;
                    self.language_tools.hide_cargo();
                    self.editor.focus();
                }
            }
            WorkspaceAction::ToggleToolWindows => {
                if let Some((project, dock)) = self.hidden_tools.take() {
                    self.show_project = project;
                    if let Some(dock) = dock {
                        self.show_dock(dock);
                    }
                } else if self.show_project || self.dock.is_some() {
                    self.hidden_tools = Some((self.show_project, self.dock));
                    self.show_project = false;
                    self.language_tools.hide_cargo();
                    self.hide_dock();
                }
            }
            WorkspaceAction::LastToolWindow => {
                if let Some(dock) = self.last_tool {
                    self.show_dock(dock);
                }
            }
            WorkspaceAction::RefreshProject => self.refresh(),
            WorkspaceAction::RebuildIndex => self.search.rebuild(),
            WorkspaceAction::SettingsPage(page) => self.open_preferences(page, ctx),
            WorkspaceAction::UndoBatch => {
                let result = self.editor.undo_batch();
                self.record_error("Couldn't undo text edits", result);
            }
            WorkspaceAction::Run(kind) => self.start_kind(kind),
            WorkspaceAction::RunSelected => self.start(self.selected_config),
            WorkspaceAction::RestartConfiguration => {
                if let Some(target) = self.restart_command_target() {
                    self.restart_target(target, ctx);
                }
            }
            WorkspaceAction::Debug => self.start_debug(ctx),
            WorkspaceAction::DebugTarget => {
                self.dock = Some(Dock::Debug);
                self.debugger.open_configuration();
            }
            WorkspaceAction::Debugger(command) => {
                if !matches!(
                    command,
                    DebugCommand::ShowExecutionPoint | DebugCommand::ToggleMuteBreakpoints
                ) {
                    self.show_dock(Dock::Debug);
                }
                self.debugger.run_command(command, &mut self.editor);
            }
            WorkspaceAction::Stop => self.stop_active_task(ctx),
            WorkspaceAction::Git(action) => {
                if matches!(action, GitShortcut::Commit) {
                    if !self.git.modal_commit() {
                        self.show_dock(Dock::Commit);
                    }
                } else {
                    self.show_dock(Dock::Git);
                }
                self.git.prepare_shortcut(action, ctx);
            }
            WorkspaceAction::GitMenu(action) => {
                if action.uses_commit_tool() {
                    self.show_dock(Dock::Commit);
                } else if !matches!(action, GitMenuAction::Refs(crate::git::RefAction::Branches)) {
                    self.show_dock(Dock::Git);
                }
                self.git.open_menu(
                    action,
                    self.editor.active_path(),
                    action
                        .needs_selection()
                        .then(|| self.editor.selection_lines())
                        .flatten(),
                    ctx,
                );
            }
            WorkspaceAction::Developer(
                dev_tools::Action::FormatSettings | dev_tools::Action::WebOptions,
            ) => {
                self.open_preferences(preferences::Page::Formatting, ctx);
            }
            WorkspaceAction::Developer(action) => self.developer_action(action),
            WorkspaceAction::Breakpoint => {
                let result = self.editor.toggle_active_breakpoint();
                self.record_error("Couldn’t toggle breakpoint", result);
            }
        }
        ctx.request_repaint();
    }

    fn find_file(&mut self, ctx: &egui::Context) {
        self.show_project = true;
        self.language_tools.hide_cargo();
        self.tree.focus_search();
        ctx.request_repaint();
    }

    fn tool_rail(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("workspace-tools")
            .exact_width(44.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::colors(ctx).tool_rail)
                    .inner_margin(egui::Margin::symmetric(4, 6)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y =
                    ((ui.available_height() - 11.0 * theme::CONTROL_HEIGHT - 8.0) / 10.0)
                        .clamp(0.0, 5.0);
                ui.vertical_centered(|ui| {
                    if icon_button(
                        ui,
                        ToolIcon::Project,
                        &format!("Project ({PROJECT_SHORTCUT})"),
                        self.show_project && !self.commit_sidebar_visible(),
                        None,
                    )
                    .clicked()
                    {
                        self.toggle_project();
                    }
                    if icon_button(
                        ui,
                        ToolIcon::Commit,
                        &self.keymap.tooltip(
                            "Commit",
                            "Activate Commit Tool Window",
                            COMMIT_SHORTCUT,
                        ),
                        self.dock == Some(Dock::Commit),
                        None,
                    )
                    .clicked()
                    {
                        self.toggle_commit_tool(ctx);
                    }
                    self.cargo_rail_button(ui);
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        ToolIcon::Configure,
                        &self
                            .keymap
                            .tooltip("Preferences…", "Preferences…", PREFERENCES_SHORTCUT),
                        self.preferences.is_some(),
                        None,
                    )
                    .clicked()
                    {
                        self.run_action(WorkspaceAction::Preferences, ctx);
                    }
                    if icon_button(
                        ui,
                        ToolIcon::Terminal,
                        "Terminal (Alt+F12)",
                        self.dock == Some(Dock::Terminal),
                        self.terminal
                            .is_running()
                            .then_some(crate::theme::colors(ui.ctx()).success),
                    )
                    .clicked()
                    {
                        self.toggle_dock(Dock::Terminal);
                    }
                    if icon_button(
                        ui,
                        ToolIcon::Git,
                        &self.keymap.tooltip("Git Log", "Show Git Log", GIT_SHORTCUT),
                        self.dock == Some(Dock::Git),
                        None,
                    )
                    .clicked()
                    {
                        self.toggle_git();
                    }
                    if icon_button(
                        ui,
                        ToolIcon::Problems,
                        &format!("Problems ({PROBLEMS_SHORTCUT})"),
                        self.dock == Some(Dock::Code),
                        None,
                    )
                    .clicked()
                    {
                        self.toggle_problems();
                    }
                    ui.add_space(6.0);
                    let run_tooltip = format!("Run output ({RUN_SHORTCUT})");
                    if icon_button(
                        ui,
                        ToolIcon::Debug,
                        &format!("Debug ({DEBUG_SHORTCUT})"),
                        self.dock == Some(Dock::Debug),
                        self.debugger
                            .active()
                            .then_some(crate::theme::colors(ui.ctx()).success),
                    )
                    .clicked()
                    {
                        self.toggle_dock(Dock::Debug);
                    }
                    for (kind, icon, label) in [
                        (RunKind::Test, ToolIcon::Test, "Test output"),
                        (RunKind::Build, ToolIcon::Build, "Build output"),
                        (RunKind::Run, ToolIcon::Run, &run_tooltip),
                    ] {
                        let active = self.dock == Some(Dock::Output) && self.output_kind == kind;
                        let indicator = match self.output_lane_state(kind) {
                            TaskState::Ready | TaskState::Stopped => None,
                            state => Some(task_tone(ui, state)),
                        };
                        if icon_button(ui, icon, label, active, indicator).clicked() {
                            self.toggle_output(kind);
                        }
                    }
                });
            });
    }

    fn toggle_output(&mut self, kind: RunKind) {
        if self.output_kind == kind || self.dock != Some(Dock::Output) {
            self.toggle_dock(Dock::Output);
        }
        self.output_kind = kind;
    }

    fn toggle_dock(&mut self, dock: Dock) {
        if self.dock == Some(dock) {
            self.hide_dock();
        } else {
            self.show_dock(dock);
        }
    }

    fn toggle_commit_tool(&mut self, ctx: &egui::Context) {
        if self.dock != Some(Dock::Commit) {
            self.git.refresh();
            ctx.request_repaint();
        }
        self.toggle_dock(Dock::Commit);
    }

    fn toggle_git(&mut self) {
        if self.dock == Some(Dock::Git) {
            self.hide_dock();
        } else {
            self.git.show_log();
            self.show_dock(Dock::Git);
        }
    }

    fn show_dock(&mut self, dock: Dock) {
        self.dock = Some(dock);
        self.last_tool = Some(dock);
        match dock {
            Dock::Terminal => self.terminal.focus(),
            Dock::Git | Dock::Commit => self.git.refresh(),
            _ => (),
        }
    }

    fn sync_code_dock(&mut self) {
        if self.intelligence.take_panel_request() {
            self.dock = Some(Dock::Code);
        } else if self.dock == Some(Dock::Code) && self.intelligence.panel_title().is_none() {
            self.dock = None;
        }
    }

    fn toggle_problems(&mut self) {
        if self.dock == Some(Dock::Code) && self.intelligence.panel_title() == Some("Problems") {
            self.hide_dock();
        } else {
            self.intelligence.show_problems();
            self.dock = Some(Dock::Code);
        }
    }

    fn hide_dock(&mut self) {
        self.dock = None;
        self.editor.focus();
    }

    fn toggle_project(&mut self) {
        self.language_tools.hide_cargo();
        if self.commit_sidebar_visible() {
            self.show_project = true;
            self.hide_dock();
            self.tree.focus_tree();
            return;
        }
        self.show_project = !self.show_project;
        if !self.show_project {
            self.editor.focus();
        }
    }

    fn commit_sidebar_visible(&self) -> bool {
        self.dock == Some(Dock::Commit)
            && matches!(
                self.dock_menu.mode(Dock::Commit),
                dock_menu::Mode::Pinned | dock_menu::Mode::Unpinned
            )
            && !self.notebook_replaces_dock()
    }

    fn commit_sidebar(&mut self, ctx: &egui::Context) {
        let width = ctx.available_rect().width();
        let panel = egui::SidePanel::left(egui::Id::new((
            ctx.viewport_id(),
            "workspace-side-tool",
            "commit",
        )))
        .default_width(self.side_widths[1].unwrap_or(310.0))
        .width_range(190.0..=(width * 0.53).max(190.0))
        .show_separator_line(false)
        .frame(sidebar_frame(ctx))
        .show(ctx, |ui| {
            ui.take_available_width();
            self.commit_content(ui, false);
        });
        self.record_sidebar_width(ctx, 1, panel.response.rect);
        if self.dock_menu.mode(Dock::Commit) == dock_menu::Mode::Unpinned {
            self.handle_unpinned_dock(ctx, panel.response.rect);
        }
    }

    fn commit_content(&mut self, ui: &mut egui::Ui, inline_review: bool) {
        tool_window_header(ui, |ui| {
            tool_window_title(ui, "Commit");
            theme::menu_button(ui, "Checks", |ui| {
                ui.weak("Check saved working files before committing");
                ui.collapsing("Pre-commit requirements", |ui| {
                    ui.set_max_width(360.);
                    ui.label("Runs direct configurations against saved working files. Use check-only formatting and lint commands. A failed check blocks the commit.");
                    for (i, label) in ["Formatting", "Lint", "Tests"].iter().enumerate() {
                        let name = &mut self.git.checks.tasks[i];
                        let selected = if name.is_empty() { "Off" } else { name.as_str() };
                        egui::ComboBox::from_label(*label)
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(name, String::new(), "Off");
                                for config in &self.project.configs {
                                    if !self.project.workflows.contains_key(&config.name)
                                        && (i != 2 || config.kind == RunKind::Test)
                                    {
                                        ui.selectable_value(name, config.name.clone(), &config.name);
                                    }
                                }
                            });
                    }
                    ui.add(egui::Slider::new(&mut self.git.checks.minimum, 0..=100)
                        .text("Minimum coverage %"));
                    if ui.button("Save requirements").clicked() {
                        self.save_navigation_state();
                        ui.close();
                    }
                });
                for (title, action) in [
                    (
                        "Inspect project",
                        WorkspaceAction::Developer(dev_tools::Action::Inspect),
                    ),
                    ("Run tests", WorkspaceAction::Run(RunKind::Test)),
                    (
                        "Run with Coverage",
                        WorkspaceAction::Menu(menus::Action::RunCoverage),
                    ),
                    (
                        "Inspection settings",
                        WorkspaceAction::SettingsPage(preferences::Page::Inspections),
                    ),
                ] {
                    if ui
                        .add_enabled(self.action_enabled(action), egui::Button::new(title))
                        .clicked()
                    {
                        ui.close();
                        self.run_action(action, ui.ctx());
                    }
                }
            });
            self.dock_header_actions(ui);
        });
        ui.collapsing("Changed line coverage", |ui| {
            self.changed_coverage_ui(ui);
            self.compare_target_ui(ui);
        });
        if self.dock == Some(Dock::Commit)
            && let Some(path) = self
                .git
                .commit_ui(ui, self.editor.has_dirty(), inline_review)
        {
            self.open_git_file(&path);
        }
    }

    fn open_git_file(&mut self, path: &Path) {
        let result = self.editor.open(path);
        if self.record_error("Couldn’t open file", result).is_some() {
            self.tree.reveal(&self.project.root, path);
            self.git.close_change_review();
        }
    }

    fn record_sidebar_width(&mut self, ctx: &egui::Context, slot: usize, rect: egui::Rect) {
        let width = rect.width();
        let kind = ["project", "commit", "cargo"][slot];
        let id = egui::Id::new((ctx.viewport_id(), "workspace-side-tool", kind));
        self.side_widths[slot] = Some(width);
        if ctx.dragged_id() == Some(id.with("__resize")) {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                id.with("measurement"),
            ));
            let colors = theme::colors(ctx);
            painter.line_segment(
                [rect.right_top(), rect.right_bottom()],
                egui::Stroke::new(2.0_f32, colors.accent),
            );
            let bounds = egui::Rect::from_min_size(
                rect.right_top() + egui::vec2(-73., 8.),
                egui::vec2(65., 24.),
            );
            painter.rect_filled(bounds, 4, colors.active);
            painter.text(
                bounds.center(),
                egui::Align2::CENTER_CENTER,
                format!("{width:.0} pt"),
                egui::FontId::monospace(12.),
                colors.text,
            );
        }
    }

    fn restore_side_widths(&mut self, widths: [Option<f32>; 3]) {
        self.side_widths = widths.map(|value| value.filter(|w| w.is_finite() && *w >= 180.));
        self.reset_widths = true;
    }

    fn restore_dock_heights(
        &mut self,
        heights: [Option<f32>; 9],
        legacy: Option<f32>,
        dock: Option<Dock>,
    ) {
        let valid = |value: &f32| value.is_finite() && *value >= 145.0;
        self.dock_menu.rendered_slot = None;
        self.dock_menu.heights = heights.map(|height| height.filter(valid));
        if self.dock_menu.heights.iter().all(Option::is_none) {
            self.dock_menu.heights.fill(legacy.filter(valid));
        }
        self.dock_height =
            dock.and_then(|dock| self.dock_menu.heights[dock_menu::dock_index(dock)]);
        self.resize_dock_to = self.dock_height;
    }

    fn bottom_dock(&mut self, ctx: &egui::Context, enabled: bool) {
        let Some(dock) = self.dock else { return };
        if self.commit_sidebar_visible() {
            return;
        }
        if self.notebook_replaces_dock() {
            return;
        }
        let mode = self.dock_menu.mode(dock);
        if matches!(
            mode,
            dock_menu::Mode::Undocked | dock_menu::Mode::Floating | dock_menu::Mode::Window
        ) {
            self.show_detached_dock(ctx, enabled, dock, mode);
            return;
        }
        let min_height = if dock == Dock::Terminal {
            self.terminal.min_dock_height() + f32::from(theme::PANEL_GAP)
        } else {
            145.0
        };
        let max_height = (ctx.content_rect().height() * 0.57).max(min_height);
        let maximized = self.window_menu.dock_maximized;
        let slot = dock_menu::dock_index(dock);
        let default = self.dock_menu.heights[slot]
            .unwrap_or(245.0)
            .clamp(min_height, max_height);
        // Layout restoration must override any previous egui panel size for this tool.
        let first_frame = !maximized && self.dock_menu.rendered_slot.replace(slot) != Some(slot);
        let height = self
            .resize_dock_to
            .take()
            .or_else(|| first_frame.then_some(default))
            .map(|height| height.clamp(min_height, max_height));
        let range = if maximized {
            let height = (ctx.available_rect().height() - 112.0).max(min_height);
            height..=height
        } else {
            height.map_or(min_height..=max_height, |height| height..=height)
        };
        // Keep egui's resize state distinct from the maximized panel and other tools.
        let id = egui::Id::new((self.viewport_id(), "workspace-dock", slot, maximized));
        let panel = egui::TopBottomPanel::bottom(id)
            .default_height(height.unwrap_or(default))
            .height_range(range)
            .resizable(!maximized)
            .show_separator_line(false)
            // Keep the gap inside the resize bounds, including at the minimum height.
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                sidebar_frame(ctx)
                    .outer_margin(egui::Margin {
                        top: theme::PANEL_GAP,
                        right: theme::PANEL_GAP,
                        ..Default::default()
                    })
                    .show(ui, |ui| {
                        ui.take_available_width();
                        self.dock_content(ui, dock, enabled);
                    });
            });
        if !maximized {
            self.dock_height = Some(panel.response.rect.height());
            self.dock_menu.heights[slot] = self.dock_height;
        }
        if mode == dock_menu::Mode::Unpinned {
            self.handle_unpinned_dock(ctx, panel.response.rect);
        }
    }

    fn dock_content(&mut self, ui: &mut egui::Ui, dock: Dock, enabled: bool) {
        ui.set_min_height(ui.available_height());
        if dock == Dock::Output {
            self.output(ui);
            return;
        }
        if dock == Dock::Commit {
            self.commit_content(ui, true);
            return;
        }
        let title = match dock {
            Dock::Debug => "Debug",
            Dock::Developer => self.developer_tools.title(),
            Dock::Terminal => "Terminal",
            Dock::Git => "Git",
            Dock::Code => self.intelligence.panel_title().unwrap_or("Code results"),
            Dock::Find => "Find",
            Dock::ViewTools => self
                .view_run
                .inspector_title()
                .unwrap_or_else(|| self.view_tool_title()),
            Dock::Output | Dock::Commit => unreachable!(),
        };
        tool_window_header(ui, |ui| {
            tool_window_title(ui, title);
            self.dock_header_actions(ui);
        });
        if self.dock.is_none() {
            return;
        }
        match dock {
            Dock::Developer => self.developer_dock(ui),
            Dock::ViewTools => {
                if self.view_run.inspector_title().is_some() {
                    self.view_run_inspector(ui);
                } else {
                    self.view_tool_panel(ui);
                }
            }

            Dock::Debug => {
                ui.add_enabled_ui(enabled, |ui| {
                    self.debugger.ui(ui, &self.project.root, &mut self.editor);
                });
            }
            Dock::Terminal => {
                ui.add_enabled_ui(enabled, |ui| self.project_terminal_ui(ui));
            }
            Dock::Git => {
                egui::ScrollArea::both()
                    .id_salt("git-tool-content")
                    .min_scrolled_width(0.0)
                    .min_scrolled_height(0.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.git
                            .ui(ui, self.editor.has_dirty(), self.editor.active_path());
                    });
            }
            Dock::Code => {
                self.intelligence
                    .panel_ui(ui, &mut self.editor, &self.project.root);
                if self.intelligence.take_resource_change() {
                    self.tree.refresh();
                    self.git.refresh();
                    self.editor.invalidate_diff();
                }
            }
            Dock::Output | Dock::Commit => unreachable!(),
            Dock::Find => {
                if let Some((path, span)) =
                    self.search.pinned_ui(ui, &self.project.root, &self.editor)
                {
                    self.open_search_result(&path, span);
                }
                if self.search.take_usage_rerun() {
                    self.intelligence.rerun_pinned_usages(&self.editor);
                }
            }
        }
    }

    fn dock_header_actions(&mut self, ui: &mut egui::Ui) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding.x = 3.0;
            if project_icon_button(ui, ToolIcon::Hide, "Hide tool window (Shift+Esc)").clicked() {
                self.hide_dock();
            }
            if self.dock.is_some_and(|dock| {
                matches!(
                    self.dock_menu.mode(dock),
                    dock_menu::Mode::Pinned | dock_menu::Mode::Unpinned
                )
            }) && !self.commit_sidebar_visible()
            {
                let (icon, label) = if self.window_menu.dock_maximized {
                    (ToolIcon::Restore, "Restore Tool Window")
                } else {
                    (ToolIcon::Maximize, "Maximize Tool Window")
                };
                if project_icon_button(ui, icon, label).clicked() {
                    self.window_menu.dock_maximized ^= true;
                }
                if let Some(dock) = self.dock {
                    let modes = project_icon_button(ui, ToolIcon::More, "Tool window options");
                    theme::menu(&modes).show(|ui| self.dock_modes(ui, dock, self.viewport_id()));
                }
            }
        });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        let compact = ctx.style().spacing.interact_size.y < theme::CONTROL_HEIGHT;
        egui::TopBottomPanel::bottom("workspace-status")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::colors(ctx).header)
                    .inner_margin(egui::Margin::symmetric(
                        theme::PANEL_INSET,
                        if compact { 3 } else { 4 },
                    )),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().icon_spacing = ui.spacing().item_spacing.x;
                    ui.spacing_mut().item_spacing.x = if compact { 4.0 } else { 6.0 };
                    self.workspace_status_navigation(ui);
                    let show_python = self.project.python.applies_to(&self.project.root)
                        || self
                            .editor
                            .active_path()
                            .is_some_and(language_tools::is_python_file);
                    if self.window_menu.status_text() {
                        self.status_indicators(ui);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if show_python {
                            self.python_status_button(ui);
                        }
                        self.view_status_widgets(ui);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if self.window_menu.status_text() {
                                self.status_activity(ui);
                            }
                        });
                    });
                });
            });
    }

    fn status_indicators(&mut self, ui: &mut egui::Ui) {
        let colors = theme::colors(ui.ctx());
        let (errors, warnings) = self
            .editor
            .active_path()
            .map_or((0, 0), |path| self.intelligence.problem_counts(path));
        let count = |n, noun| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
        let (label, color) = match (errors, warnings) {
            (0, 0) => ("Problems".to_owned(), colors.muted),
            (0, _) => (count(warnings, "warning"), colors.warning),
            (_, 0) => (count(errors, "error"), colors.error),
            _ => (
                format!(
                    "{} · {}",
                    count(errors, "error"),
                    count(warnings, "warning")
                ),
                colors.error,
            ),
        };
        let problems = ui
            .add(
                icons::button(
                    ToolIcon::Problems,
                    RichText::new(label).small().color(color),
                )
                .style(|button| button.frame_when_inactive(false)),
            )
            .on_hover_ui(|ui| {
                ui.label(format!("Open Problems ({PROBLEMS_SHORTCUT})"));
                if self.editor.active_path().is_some() {
                    ui.weak(format!(
                        "Active file · {} · {}",
                        count(errors, "error"),
                        count(warnings, "warning")
                    ));
                }
            });
        if problems.clicked() {
            self.toggle_problems();
        }
        if ui.available_width() > 420.
            && ui
                .button("Health")
                .on_hover_text(self.search.index_status())
                .clicked()
        {
            self.open_preferences(preferences::Page::Health, ui.ctx());
        }
        let count = self.stop_targets().count();
        if count > 0 {
            let caption = if count == 1 {
                "1 running task".into()
            } else {
                format!("{count} running tasks")
            };
            if ui
                .add(
                    icons::button(
                        ToolIcon::Run,
                        RichText::new(caption).small().color(colors.success),
                    )
                    .style(|button| button.frame_when_inactive(false)),
                )
                .on_hover_text("Show running processes")
                .clicked()
            {
                self.run_run_menu(run_menu::Action::Processes, ui.ctx());
            }
        }
        if ui.available_width() > 350.0 {
            let activity = if self.show_project && self.tree.indexing() {
                Some("Indexing files…")
            } else if self.search.searching() {
                Some("Searching…")
            } else {
                None
            };
            if let Some(activity) = activity {
                ui.add(egui::Spinner::new().size(11.0));
                ui.label(RichText::new(activity).small().color(colors.muted));
            }
        }
    }

    fn status_activity(&mut self, ui: &mut egui::Ui) {
        self.editor.save_status(ui);
        self.intelligence.installation_status(ui, &self.editor);
        if !matches!(self.dock, Some(Dock::Git | Dock::Commit)) {
            self.git.feedback_ui(ui, false);
        }
        if let Some(error) = &self.error {
            if ui
                .add(quiet_button("×"))
                .on_hover_text("Dismiss message")
                .clicked()
            {
                self.error = None;
            } else {
                ui.add(
                    egui::Label::new(
                        RichText::new(error)
                            .small()
                            .color(ui.visuals().error_fg_color),
                    )
                    .truncate(),
                )
                .on_hover_text(error);
            }
            return;
        }

        if let Some(status) = self.macro_status() {
            ui.label(
                RichText::new(status)
                    .small()
                    .color(ui.visuals().hyperlink_color),
            );
        }
        if let Some(notice) = self.intelligence.status() {
            ui.add(
                egui::Label::new(
                    RichText::new(notice)
                        .small()
                        .color(ui.visuals().weak_text_color()),
                )
                .truncate(),
            )
            .on_hover_text(notice);
        }
    }

    fn files(&mut self, ctx: &egui::Context, artwork: &mut ArtworkCache) {
        let panel = tool_sidebar(ctx, "project", self.side_widths[0]).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Label::new(RichText::new("Project").size(13.).strong())
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text("Double-click to hide Project")
                    .double_clicked()
                {
                    self.show_project = false;
                    self.editor.focus();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding.x = 5.0;
                    if project_icon_button(
                        ui,
                        ToolIcon::Hide,
                        &format!("Hide Project ({PROJECT_SHORTCUT})"),
                    )
                    .clicked()
                    {
                        self.show_project = false;
                        self.editor.focus();
                    }
                    let options = project_icon_button(ui, ToolIcon::More, "Project options");
                    theme::menu(&options).show(|ui| {
                        let active = self
                            .editor
                            .active_path()
                            .filter(|path| path.starts_with(&self.project.root));
                        if ui
                            .add_enabled(active.is_some(), egui::Button::new("Select Opened File"))
                            .clicked()
                            && let Some(path) = active
                        {
                            self.tree.reveal(&self.project.root, path);
                            ui.close();
                        }
                        if ui.button("Collapse All Folders").clicked() {
                            self.tree.collapse_all();
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Refresh files and configurations").clicked() {
                            self.refresh();
                            artwork.invalidate(&self.project.root);
                            ctx.request_repaint_of(egui::ViewportId::ROOT);
                            ui.close();
                        }
                        ui.separator();
                        let mut follow = self.tree.follow_open_file();
                        if ui
                            .checkbox(&mut follow, "Always select opened file")
                            .changed()
                        {
                            self.tree.set_follow_open_file(follow);
                        }
                        let mut single_click = self.tree.open_on_single_click();
                        if ui
                            .checkbox(&mut single_click, "Open files with single click")
                            .changed()
                        {
                            self.tree.set_open_on_single_click(single_click);
                        }
                        let mut options = self.tree.options();
                        let compact = ui.checkbox(&mut options[2], "Compact single-folder paths");
                        let nest = ui.checkbox(&mut options[3], "Nest tests and source maps");
                        if compact.changed() || nest.changed() {
                            self.tree.set_options(options);
                        }
                        self.tree.visibility_options(ui, &self.project.root);
                    });
                    if project_icon_button(ui, ToolIcon::Find, "Find file by name").clicked() {
                        self.tree.focus_search();
                    }
                    let create = project_icon_button(ui, ToolIcon::Plus, "Create a file or folder");
                    theme::menu(&create).show(|ui| {
                        for (label, directory) in [("New file…", false), ("New folder…", true)]
                        {
                            if ui.button(label).clicked() {
                                let parent = self.tree.creation_parent(&self.project.root);
                                self.new_entry =
                                    Some(NewEntry::new(parent.to_path_buf(), directory));
                                ui.close();
                            }
                        }
                    });
                });
            });
            let inline = self.tree_name_input(ui);
            self.attached_project_folders_ui(ui);
            if inline {
                ui.disable();
            }
            let colors = theme::colors(ctx);
            match self
                .tree
                .ui(ui, &self.project, self.editor.active_path(), |path| {
                    self.git.file_status(path, colors)
                }) {
                Some(FileBrowserAction::Open(path)) => {
                    let result = self.editor.open(&path);
                    self.record_error("Couldn’t open file", result);
                    ctx.request_repaint();
                }
                Some(FileBrowserAction::OpenInRightSplit(path)) => {
                    let result = self.editor.open_right(&path, None);
                    self.record_error("Couldn’t open file in right split", result);
                    ctx.request_repaint();
                }
                Some(FileBrowserAction::RevealInFileManager(path)) => {
                    self.open_in_system(path, true, ctx);
                }
                Some(FileBrowserAction::OpenTerminal(folder)) => {
                    self.open_terminal_in_folder(folder, ctx);
                }
                Some(FileBrowserAction::LocalHistory(path)) => self.history.open(Some(&path)),
                Some(FileBrowserAction::Create { parent, directory }) => {
                    self.new_entry = Some(NewEntry::new(parent, directory));
                    self.inline_creation = true;
                    ctx.request_repaint();
                }
                Some(FileBrowserAction::ReviewMove { source, folder }) => {
                    self.review_move(source, folder, ctx)
                }
                Some(FileBrowserAction::Manage { path, operation }) => {
                    self.manage_project_entry(path, operation, ctx);
                    if operation == crate::project::EntryOperation::Rename {
                        self.project_tools.inline_rename = true;
                    }
                }
                Some(FileBrowserAction::Preview(path)) => {
                    let result = self.editor.preview(&path);
                    self.record_error("Couldn’t preview file", result);
                }
                Some(FileBrowserAction::Refresh) => {
                    self.refresh();
                    artwork.invalidate(&self.project.root);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
                None => {}
            }
        });
        self.record_sidebar_width(ctx, 0, panel.response.rect);
    }

    fn edit(&mut self, ctx: &egui::Context, editing: bool) {
        if self.agent_menu.replaces_editor() {
            self.agent_editor(ctx);
            return;
        }
        let revision = self.editor.revision;
        let notebook = self.notebook_visible();
        let annotation = self.git.line_annotation(
            self.editor.active_document().filter(|doc| {
                !notebook && self.editor.show_blame() && !self.editor.resource_is_dirty(&doc.path)
            }),
            ctx,
        );
        let background = if notebook {
            theme::colors(ctx).canvas
        } else {
            self.editor.background()
        };
        let frame = egui::Frame::new().fill(background);
        let frame = if self.view_appearance.clean_layout() {
            frame
        } else {
            frame
                .corner_radius(theme::PANEL_RADIUS)
                .outer_margin(egui::Margin::symmetric(theme::PANEL_GAP, 0))
        };
        let find = egui::CentralPanel::default()
            .frame(frame)
            .show(ctx, |ui| {
                if self.commit_sidebar_visible()
                    && !self.view_appearance.clean_layout()
                    && self.git.has_change_review()
                {
                    if let Some(path) = self.git.change_review_ui(ui, self.editor.has_dirty(), true)
                    {
                        self.open_git_file(&path);
                    }
                    if !self.git.has_change_review() {
                        self.editor.focus();
                    }
                    return false;
                }
                if notebook {
                    self.notebook_editor(ui, editing);
                    return false;
                }
                let markers = self
                    .editor
                    .active_path()
                    .map_or_else(Vec::new, |path| self.intelligence.markers(path));
                let mut hints = std::borrow::Cow::Borrowed(self.intelligence.hints(&self.editor));
                if let Some(path) = self.editor.active_path()
                    && !self.editor.resource_is_dirty(path)
                    && let Some(hint) = self.debugger.inline_values(path)
                {
                    hints.to_mut().push(hint);
                } else if let Some(hint) = annotation {
                    hints.to_mut().push(hint);
                }
                self.editor.navigation_annotations(
                    self.intelligence.highlights(&self.editor),
                    &self.intelligence.breadcrumbs(&self.editor),
                );
                let coverage = self.editor.active_path().and_then(|path| {
                    if !self.run_menu.coverage_visible() || self.editor.resource_is_dirty(path) {
                        return None;
                    }
                    let (_, report) = self.tests.report.as_ref()?;
                    report.coverage.iter().find(|file| file.path == path)
                });
                let statuses = self
                    .editor
                    .active_path()
                    .and_then(|path| self.feedback.statuses.get_key_value(path));
                let gutter = TestGutter {
                    statuses: statuses.map(|(_, values)| values),
                    status_path: statuses.map(|(path, _)| path.as_path()),
                    pytest: self.pytest_config().is_some(),
                    unittest: self.project.configs.iter().any(testing::supports_unittest),
                    rust: self.project.configs.iter().any(testing::supports_rust),
                    javascript: self
                        .project
                        .configs
                        .iter()
                        .any(testing::supports_javascript),
                    coverage_path: coverage.map(|file| file.path.as_path()),
                    covered_lines: coverage.map_or(&[], |file| file.covered.as_slice()),
                    missed_lines: coverage.map_or(&[], |file| file.missed.as_slice()),
                };
                self.editor.ui_with_context_menus(
                    ui,
                    &markers,
                    &hints,
                    gutter,
                    ContextMenus {
                        root: &self.project.root,
                        supports_code: &|path, action| {
                            self.intelligence.supports_path_action(action, path)
                        },
                        breakpoint_enabled: &|path, line| {
                            self.debugger.breakpoint_enabled(path, line)
                        },
                        bookmarks: &|path| {
                            self.navigation_tools
                                .bookmarks_for(&self.project.root, path)
                        },
                    },
                )
            })
            .inner;
        let changed = self.editor.revision != revision;
        self.intelligence.after_editor(
            &mut self.editor,
            ctx,
            changed,
            editing && !notebook,
            &self.debugger,
        );
        while let Some(path) = self.editor.take_breakpoint_change() {
            self.debugger.update_breakpoints(&self.editor, &path);
        }
        if find {
            self.run_action(WorkspaceAction::Search(Scope::Files, false), ctx);
        }
        if let Some(action) = self.editor.take_test_action()
            && editing
        {
            self.start_gutter_test(action);
        }
        if let Some(action) = self.editor.take_context_action()
            && editing
        {
            match action {
                EditorContextAction::Code(action) => {
                    self.run_action(WorkspaceAction::Code(action), ctx);
                }
                EditorContextAction::DefinitionAt(position) => {
                    self.intelligence.definition_at(&self.editor, position);
                }
                EditorContextAction::Back => self.run_action(WorkspaceAction::NavigateBack, ctx),
                EditorContextAction::Forward => {
                    self.run_action(WorkspaceAction::NavigateForward, ctx)
                }
                EditorContextAction::GoToLine => self.run_action(WorkspaceAction::GoToLine, ctx),
                EditorContextAction::FindInFiles => {
                    self.run_action(WorkspaceAction::Search(Scope::Text, false), ctx);
                }
                EditorContextAction::Reveal(path) => {
                    self.show_project = true;
                    self.language_tools.hide_cargo();
                    self.tree.reveal(&self.project.root, &path);
                    ctx.request_repaint();
                }
                EditorContextAction::LocalHistory(path) => self.history.open(Some(&path)),
                EditorContextAction::RevealInFileManager(path) => {
                    self.open_in_system(path, true, ctx);
                }
                EditorContextAction::OpenTerminal(folder) => {
                    self.open_terminal_in_folder(folder, ctx);
                }
                EditorContextAction::ToggleBreakpointEnabled { path, line } => {
                    self.debugger
                        .toggle_breakpoint_enabled(&self.editor, &path, line);
                    ctx.request_repaint();
                }
                EditorContextAction::EditBreakpoint { path, line } => {
                    self.debugger.edit_breakpoint(path, line);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn output_contents(&mut self, ui: &mut egui::Ui) -> Option<TestViewAction> {
        tool_window_header(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for kind in TASK_KINDS {
                let config = self
                    .index_for(kind)
                    .and_then(|index| self.project.configs.get(index));
                let start_enabled =
                    config.is_some_and(|config| self.running_target_for(config).is_none());
                let state = self.output_lane_state(kind);
                let target = if kind == RunKind::Run {
                    self.runs
                        .selected
                        .map_or(StopTarget::Output(kind), StopTarget::Run)
                } else {
                    StopTarget::Output(kind)
                };
                let lane = task_lane(ui, kind, state, config.is_some(), self.output_kind == kind);
                if lane.clicked() {
                    self.output_kind = kind;
                }
                let mut start = false;
                let mut stop = false;
                theme::context_menu(&lane).show(|ui| {
                    start = ui
                        .add_enabled(start_enabled, egui::Button::new(kind.to_string()))
                        .clicked();
                    if start {
                        ui.close();
                    }
                    ui.separator();
                    if let Some(task) = self.console_runner_mut(target) {
                        stop = task_output_menu(ui, task, false);
                    }
                });
                if start {
                    self.start_kind(kind);
                }
                if stop {
                    self.stop_target(target);
                }
            }
            if self.output_kind == RunKind::Test && self.workflows.state(RunKind::Test).is_none() {
                let report = self.tests.report.as_ref().map(|(_, report)| report);
                let supported = self.tests.active.is_some() || self.tests.pending_report.is_some();
                if supported || report.is_some() {
                    ui.separator();
                }
                let coverage = supported
                    && self
                        .selected_test_config()
                        .is_some_and(testing::supports_coverage);
                self.tests.view.tabs(ui, supported, coverage, report);
            }
            self.dock_header_actions(ui);
        });
        self.dock?;
        if self.output_kind == RunKind::Run {
            self.run_output_picker(ui);
        }
        if self.show_workflow(ui) {
            return None;
        }
        let test = self.output_kind == RunKind::Test;
        let supports_coverage = test
            && self
                .selected_test_config()
                .is_some_and(testing::supports_coverage);
        let target = self.viewed_output();
        let task_running = self.console_runner(target)?.is_running();
        let run_state = match target {
            StopTarget::Run(id) => self.runs.get(id).map(|run| run.state()),
            _ => None,
        };
        let console_active = !test || self.tests.view.pane() == TestPane::Output;
        let can_restart = self.can_restart_target(target);
        let can_close = matches!(target, StopTarget::Run(id) if self.runs.get(id).is_some_and(|run| !run.running()));
        let mut restart = false;
        let mut stop = false;
        let mut close = false;
        let rerun_test = test
            && self.output_state(RunKind::Test) == TaskState::Failed
            && self.test_rerun_available();
        let mut rerun = false;
        let mut run_coverage = false;
        ui.horizontal(|ui| {
            let Some(task) = self.console_runner_mut(target) else {
                return;
            };
            let caption = task.task_name().unwrap_or("Task output");
            let rerun_label = rerun_test.then(|| format!("Rerun {caption}"));
            ui.scope(|ui| {
                ui.set_max_width((ui.available_width() * 0.25).clamp(85.0, 190.0));
                ui.add(egui::Label::new(RichText::new(caption).strong()).truncate())
                    .on_hover_text(caption);
            });
            if let Some(state) = run_state.filter(|state| *state != TaskState::Failed) {
                ui.colored_label(task_tone(ui, state), format!("{state:?}"));
            }
            if let Some(elapsed) = task.elapsed() {
                ui.label(
                    RichText::new(format_elapsed(elapsed))
                        .monospace()
                        .small()
                        .color(ui.visuals().weak_text_color()),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        console_active && !task.output().is_empty(),
                        quiet_button("Clear"),
                    )
                    .clicked()
                {
                    task.clear();
                }
                if ui
                    .add_enabled(
                        console_active && !task.output().is_empty(),
                        quiet_button("Copy All"),
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(task.output().to_owned());
                }
                if task.is_running() && ui.add(quiet_button("Stop")).clicked() {
                    stop = true;
                }
                if can_restart && ui.add(quiet_button("Restart")).clicked() {
                    restart = true;
                }
                if can_close && ui.add(quiet_button("Close Output")).clicked() {
                    close = true;
                }
                if supports_coverage {
                    run_coverage = ui
                        .add_enabled(!task_running, quiet_button("Run with Coverage"))
                        .clicked();
                }
                if task.state() == TaskState::Failed {
                    if let Some(label) = rerun_label.as_deref() {
                        rerun = ui.add(quiet_button(label)).clicked();
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(task.status()).color(task_tone(ui, task.state())),
                        )
                        .truncate(),
                    )
                    .on_hover_text(task.status());
                }
            });
        });
        if stop {
            self.stop_target(target);
        }
        if restart {
            self.restart_target(target, ui.ctx());
        }
        if close && let StopTarget::Run(id) = target {
            self.runs.close(id);
            return None;
        }
        if rerun {
            self.rerun_viewed_test(ui.ctx());
        }
        if run_coverage && let Some(config) = self.selected_test_config().cloned() {
            self.start_test(config, TestMode::Coverage, &[]);
        }

        if test {
            if self
                .feedback
                .ui(ui, !task_running && self.tests.report.is_some())
            {
                self.run_changed_tests();
            }
            self.affected_ui(ui, !task_running && self.tests.report.is_some());
            let report = self.tests.report.as_ref().map(|(_, report)| report);
            if self.tests.view.pane() != TestPane::Output {
                return self.tests.view.ui(
                    ui,
                    report,
                    &self.project.root,
                    task_running || self.tests.pending_report.is_some(),
                );
            }
            if self
                .tests
                .active
                .as_ref()
                .is_some_and(|active| active.mode.interactive())
                && self.tasks[task_index(RunKind::Test)].state() == TaskState::Running
            {
                self.debugger_prompt(ui);
            }
        }

        self.task_location_links(ui);
        self.task_console(ui);
        None
    }

    fn output(&mut self, ui: &mut egui::Ui) {
        match self.output_contents(ui) {
            Some(TestViewAction::Jump { path, line }) => {
                let position = Position {
                    line: line.saturating_sub(1).try_into().unwrap_or(u32::MAX),
                    character: 0,
                };
                let result = self.editor.jump_to(
                    &path,
                    Span {
                        start: position,
                        end: position,
                    },
                );
                self.record_error("Couldn’t open test location", result);
            }
            Some(TestViewAction::RerunFailed) => self.rerun_failed_tests(TestMode::Run),
            Some(TestViewAction::DebugFailed) => self.rerun_failed_tests(TestMode::DebugFailure),
            Some(TestViewAction::RerunTest(selector)) => {
                if let Some((config, _)) = &self.tests.report {
                    self.start_test(config.clone(), TestMode::Run, &[selector]);
                }
            }
            None => {}
        }
    }

    fn task_console(&mut self, ui: &mut egui::Ui) {
        let kind = self.output_kind;
        let target = self.viewed_output();
        let configured = self.index_for(kind).is_some() || matches!(target, StopTarget::Run(_));
        let key = match target {
            StopTarget::Run(id) => egui::Id::new(("run-session", id)),
            _ => egui::Id::new(("task-kind", task_index(kind))),
        };
        let Some(task) = self.console_runner_mut(target) else {
            return;
        };
        let console = preview_frame(ui.ctx()).show(ui, |ui| {
            let background = ui.interact(
                ui.available_rect_before_wrap(),
                ui.make_persistent_id(("task-console", key)),
                egui::Sense::click(),
            );
            ui.set_min_size(ui.available_size());
            if task.output().is_empty() {
                let hint = if task.is_running() {
                    theme::tool_notice(ui, "Waiting for output…", true)
                } else if configured {
                    theme::tool_notice(ui, "Start a task to see its output here.", false)
                } else {
                    theme::tool_notice(
                        ui,
                        "Choose Configure Tasks… in the toolbar to add a configuration.",
                        false,
                    )
                };
                return background | hint;
            }
            let text = task_output_text(ui, key, task);
            background | text
        });
        let mut stop = false;
        theme::context_menu(&console.inner).show(|ui| {
            stop = task_output_menu(ui, task, true);
        });
        if stop {
            self.stop_target(target);
        }
    }

    fn debugger_prompt(&mut self, ui: &mut egui::Ui) {
        let mut command = None;
        ui.horizontal_wrapped(|ui| {
            for (label, input) in [
                ("Continue", "continue"),
                ("Step Over", "next"),
                ("Step Into", "step"),
            ] {
                if ui.add(quiet_button(label)).clicked() {
                    command = Some(input.to_owned());
                }
            }
            let response = ui.add(
                theme::text_field(&mut self.tests.debugger_command)
                    .hint_text("Pdb command")
                    .desired_width(140.0)
                    .char_limit(512),
            );
            if std::mem::take(&mut self.tests.focus_debugger) {
                response.request_focus();
            }
            let submitted =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if submitted || ui.add(quiet_button("Send")).clicked() {
                command = Some(self.tests.debugger_command.clone());
                response.request_focus();
            }
        });
        if let Some(command) = command {
            let result = self.tasks[task_index(RunKind::Test)].send_line(&command);
            if self
                .record_error("Couldn’t send debugger command", result)
                .is_some()
            {
                self.tests.debugger_command.clear();
            }
        }
    }

    fn record_error<T>(&mut self, message: &str, result: io::Result<T>) -> Option<T> {
        match result {
            Ok(value) => {
                self.error = None;
                Some(value)
            }
            Err(error) => {
                self.error = Some(format!("{message}. {error}"));
                None
            }
        }
    }

    fn refresh(&mut self) {
        self.search.invalidate_project_index();
        self.git.refresh();
        self.tree.refresh();
        self.tree.reload_visibility();
        self.language_tools.reload_cargo(&self.project.root);
        let refreshed = Project::open(&self.project.root);
        if let Some(project) = self.record_error("Couldn’t refresh project", refreshed) {
            let current = self
                .project
                .configs
                .get(self.selected_config)
                .map(|config| &config.name);
            self.selected_config = project
                .configs
                .iter()
                .position(|config| Some(&config.name) == current)
                .unwrap_or_default();
            self.error = project.config_error.clone();
            self.project = project;
            self.sync_python_interpreter();
        }
    }

    fn index_for(&self, kind: RunKind) -> Option<usize> {
        if self
            .project
            .configs
            .get(self.selected_config)
            .is_some_and(|config| config.kind == kind)
        {
            Some(self.selected_config)
        } else {
            self.project
                .configs
                .iter()
                .position(|config| config.kind == kind)
        }
    }

    fn start_kind(&mut self, kind: RunKind) {
        if let Some(index) = self.index_for(kind) {
            self.start(index);
        }
    }

    fn start(&mut self, index: usize) {
        let Some(config) = self.project.configs.get(index).cloned() else {
            return;
        };
        self.remember_project_task(&config);
        if config.kind == RunKind::Run {
            self.start_run_configuration(&config);
        } else {
            self.start_local_configuration(&config);
        }
    }

    fn start_local_configuration(&mut self, config: &RunConfig) {
        if self.needs_launch_save() {
            let config = config.clone();
            self.defer_launch(move |workspace, _| workspace.start_local_configuration(&config));
            return;
        }
        let started = if self.project.workflows.contains_key(&config.name) {
            self.launch_workflow(config)
        } else {
            self.start_tool_task(config)
        };
        if started {
            self.active_configurations[task_index(config.kind)] = Some(config.name.clone());
        }
    }

    fn start_tool_task(&mut self, config: &RunConfig) -> bool {
        if self.needs_launch_save() {
            let config = config.clone();
            self.defer_launch(move |workspace, _| {
                workspace.start_tool_task(&config);
            });
            return false;
        }
        if config.kind == RunKind::Test {
            return self.start_test(config.clone(), TestMode::Run, &[]);
        }
        if !self.prepare_task(config.kind) {
            return false;
        }
        let config = self.project.python.task(config);
        let result = self.tasks[task_index(config.kind)].start(&self.project.root, &config);
        self.record_error("Couldn’t start the task", result)
            .is_some()
    }

    fn needs_launch_save(&self) -> bool {
        self.editor.autosaving()
            || self.editor.has_dirty()
            || self.formatting_before_upload()
            || self.edit_menu_dirty()
            || self.developer_tools.dirty()
    }

    fn defer_launch(
        &mut self,
        launch: impl FnOnce(&mut Workspace, &egui::Context) + Send + 'static,
    ) {
        if self.after_save.is_some() {
            self.error = Some("A task is already waiting for files to save.".into());
            return;
        }
        self.after_save = Some(Box::new(launch));
        self.launch_save_started = self.editor.autosaving() || self.formatting_before_upload();
        self.error = None;
    }

    fn resume_after_save(&mut self, ctx: &egui::Context) {
        if self.after_save.is_none() {
            return;
        }
        if self.close_confirmation || self.error.is_some() {
            self.after_save = None;
            return;
        }
        if !self.launch_save_started {
            self.launch_save_started = true;
            if let Err(error) = self.save_with_tools(ctx, true) {
                self.error = Some(format!("Couldn’t save before launch. {error}"));
                self.after_save = None;
                return;
            }
        }
        if self.editor.autosaving() || self.formatting_before_upload() {
            return;
        }
        if let Some(launch) = self.after_save.take() {
            if self.needs_launch_save() {
                self.error = Some(
                    "Files changed while saving. Review your edits and start the task again."
                        .into(),
                );
            } else {
                launch(self, ctx);
            }
        }
    }

    fn prepare_task(&mut self, kind: RunKind) -> bool {
        if !self.tasks_allowed() {
            return false;
        }
        self.select_process(StopTarget::Output(kind));
        if self.output_running(kind) {
            self.error = Some(format!(
                "A {kind} task is already running. Stop it in Output to start another."
            ));
            return false;
        }
        self.clear_configuration_restart(kind);
        self.active_configurations[task_index(kind)] = None;
        self.clear_finished_workflow(kind);
        if self.needs_launch_save() {
            self.error =
                Some("Save files and wait for formatting before retrying this task.".into());
            return false;
        }
        self.error = None;
        true
    }

    fn selected_test_config(&self) -> Option<&RunConfig> {
        self.index_for(RunKind::Test)
            .and_then(|index| self.project.configs.get(index))
    }

    fn pytest_config(&self) -> Option<&RunConfig> {
        self.selected_test_config()
            .filter(|config| testing::supports_pytest(config))
            .or_else(|| {
                self.project
                    .configs
                    .iter()
                    .find(|config| testing::supports_pytest(config))
            })
    }

    fn start_gutter_test(&mut self, action: TestAction) {
        let root = &self.project.root;
        let matches = |config: &&RunConfig| {
            action.path.starts_with(root.join(&config.cwd))
                && testing::framework(config, root)
                    .is_some_and(|framework| framework.supports_marker(action.kind, action.debug))
        };
        let config = self.selected_test_config().filter(matches).or_else(|| {
            self.project
                .configs
                .iter()
                .filter(matches)
                .max_by_key(|config| config.cwd.components().count())
        });
        let Some((config, selector)) = config.and_then(|config| {
            let selector = testing::test_selector(
                &self.project.root,
                config,
                &action.path,
                &action.name,
                action.suite.as_deref(),
            )?;
            Some((config.clone(), selector))
        }) else {
            self.error = Some(
                "Couldn’t resolve this test. Select a matching test configuration.".to_owned(),
            );
            return;
        };
        let mode = if action.debug {
            TestMode::Debug
        } else {
            TestMode::Run
        };
        self.start_test(config, mode, &[selector]);
    }

    fn start_test(&mut self, base: RunConfig, mode: TestMode, selectors: &[TestSelector]) -> bool {
        if self.needs_launch_save() {
            let selectors = selectors.to_vec();
            self.defer_launch(move |workspace, _| {
                workspace.start_test(base, mode, &selectors);
            });
            return false;
        }
        if !self.prepare_task(RunKind::Test) {
            return false;
        }
        let mut report_notice = None;
        let run = if testing::framework(&base, &self.project.root).is_some() {
            match TestRun::prepare(&base, &self.project.root, mode, selectors) {
                Ok(run) => Some(run),
                Err(error) if matches!(mode, TestMode::Run) && selectors.is_empty() => {
                    report_notice =
                        Some(format!("Couldn’t prepare structured test results. {error}"));
                    None
                }
                Err(error) => {
                    self.error = Some(format!("Couldn’t prepare the test run. {error}"));
                    return false;
                }
            }
        } else if selectors.is_empty() && mode == TestMode::Run {
            None
        } else {
            self.error =
                Some("This configuration does not support running selected tests.".to_owned());
            return false;
        };
        self.tests = Tests::default();
        self.tests.changed.started = Some(std::time::SystemTime::now());
        let config = self
            .project
            .python
            .task(run.as_ref().map_or(&base, |run| &run.config));
        let task = &mut self.tasks[task_index(RunKind::Test)];
        let debug = mode.interactive();
        let result = if let Some(directory) = run.as_ref().and_then(TestRun::deferred_python_path) {
            task.start_with_python_path(&self.project.root, &config, debug, directory)
        } else if debug {
            task.start_interactive(&self.project.root, &config)
        } else if let Some(recording) = run.as_ref().and_then(TestRun::recording_path) {
            task.start_recording(
                &self.project.root,
                &config,
                &recording,
                testing::MAX_REPORT_BYTES + 1,
            )
        } else {
            task.start(&self.project.root, &config)
        };
        if self
            .record_error("Couldn’t start the test task", result)
            .is_none()
        {
            return false;
        }
        self.error = report_notice;
        self.feedback.pending = None;
        let target = (mode == TestMode::Run
            && run.is_some()
            && self.project.configs.contains(&base)
            && !self.project.workflows.contains_key(&base.name))
        .then(|| (base.clone(), selectors.to_vec()));
        if self.feedback.target != target {
            self.feedback.enabled = false;
        }
        self.feedback.target = target;
        self.feedback.saved_since_start.clear();
        self.project_tools.remember_test(&base, mode, selectors);
        self.tests.active = run.map(|run| ActiveTest { base, mode, run });
        self.tests.focus_debugger = debug;
        true
    }

    fn finish_test(&mut self, ctx: &egui::Context) {
        let task = &self.tasks[task_index(RunKind::Test)];
        if task.is_running() {
            return;
        }
        if task.state() == TaskState::Stopped {
            self.tests.active = None;
            return;
        }
        if let Some(ActiveTest { base, mode, run }) = self.tests.active.take() {
            let (sender, receiver) = std::sync::mpsc::channel();
            let root = self.project.root.clone();
            let ctx = ctx.clone();
            if let Err(error) = std::thread::Builder::new().spawn(move || {
                let _ = sender.send((base, mode, run.finish(&root)));
                ctx.request_repaint();
            }) {
                self.error = Some(format!("Couldn’t start reading test results. {error}"));
                return;
            }
            self.tests.pending_report = Some(receiver);
        }
        let Some(receiver) = &self.tests.pending_report else {
            return;
        };
        let (base, mode, result) = match receiver.try_recv() {
            Ok(report) => report,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.tests.pending_report = None;
                self.error = Some("The test report could not be read.".to_owned());
                return;
            }
        };
        self.tests.pending_report = None;
        match result {
            Ok(report) => {
                if matches!(mode, TestMode::Coverage)
                    && (!report.coverage.is_empty() || report.coverage_error.is_some())
                {
                    self.run_menu.show_coverage();
                    self.tests.view.show_coverage();
                } else if !mode.interactive() && !report.cases.is_empty() {
                    self.tests.view.show_results();
                }
                self.feedback.record(&base, &report);
                self.save_navigation_state();
                self.tests.report = Some((base, report));
            }
            Err(error) => self.error = Some(format!("Couldn’t read test results. {error}")),
        }
    }

    fn can_debug_failed_tests(&self) -> bool {
        !self.output_running(RunKind::Test)
            && self.tests.report.as_ref().is_some_and(|(config, report)| {
                testing::supports_pytest(config)
                    && report
                        .cases
                        .iter()
                        .any(|case| case.status == TestStatus::Failed && case.selector.is_some())
            })
    }

    fn rerun_failed_tests(&mut self, mode: TestMode) {
        let Some((config, report)) = &self.tests.report else {
            return;
        };
        let selectors: Vec<_> = report
            .cases
            .iter()
            .filter(|case| matches!(case.status, TestStatus::Failed))
            .filter_map(|case| case.selector.clone())
            .collect();
        if !selectors.is_empty() {
            self.start_test(config.clone(), mode, &selectors);
        }
    }

    fn config_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.configuration else {
            return;
        };
        let response = dialog::show(ctx, egui::Id::new("configure-tasks"), 870.0, |ui| {
            dialog.ui(ui, &self.project.root)
        });
        match response.inner {
            ConfigAction::None if response.should_close() => self.configuration = None,
            ConfigAction::Cancel => self.configuration = None,
            ConfigAction::Save => {
                if dialog.config_stamp != self.project.config_stamp {
                    dialog.error = Some(
                        "Configurations changed on disk. Reopen this dialog to load the latest version."
                            .into(),
                    );
                    return;
                }
                let configs = match dialog.configs() {
                    Ok(configs) => configs,
                    Err(error) => {
                        dialog.error = Some(error);
                        return;
                    }
                };
                let workflows: BTreeMap<_, _> = dialog
                    .items
                    .iter()
                    .filter(|item| !item.steps.is_empty())
                    .map(|item| (item.name.trim().to_owned(), item.steps.clone()))
                    .collect();
                for name in workflows.keys() {
                    if let Err(error) = workflows::plan(&configs, &workflows, name) {
                        dialog.error = Some(error);
                        return;
                    }
                }
                let result = if dialog.restore
                    && workflows.is_empty()
                    && configs == self.project.detected_configs()
                {
                    self.project.reset_configs()
                } else if configs == self.project.configs
                    && workflows == self.project.workflows
                    && self.project.config_error.is_none()
                {
                    Ok(())
                } else {
                    self.project.save_configs(&configs, &workflows)
                };
                match result {
                    Ok(()) => {
                        self.selected_config = dialog.selected.unwrap_or_default();
                        self.project.configs = configs;
                        self.project.workflows = workflows;
                        self.project.config_error = None;
                        self.error = None;
                        self.configuration = None;
                    }
                    Err(error) => {
                        dialog.error = Some(format!("Couldn’t save configurations. {error}"))
                    }
                }
            }
            ConfigAction::Detect => {
                *dialog = ConfigDialog::new(
                    &self.project.detected_configs(),
                    &BTreeMap::new(),
                    0,
                    dialog.config_stamp.clone(),
                );
                dialog.restore = true;
            }
            ConfigAction::None => (),
        }
    }

    fn project_image_dialog(&mut self, ctx: &egui::Context, artwork: &mut ArtworkCache) {
        if let Some(dialog) = &mut self.project_image
            && dialog.show(ctx, &self.project.root, &self.project.name, artwork)
        {
            self.project_image = None;
        }
    }

    fn new_entry_dialog(&mut self, ctx: &egui::Context) {
        let Some(entry) = &mut self.new_entry else {
            return;
        };
        let mut create = false;
        let mut cancel = false;
        let response = dialog::show(ctx, egui::Id::new("create-file-entry"), 410.0, |ui| {
            dialog::heading(
                ui,
                if entry.choose_kind {
                    "New Project Entry"
                } else if entry.directory {
                    "New Folder"
                } else {
                    "New File"
                },
            );
            if entry.choose_kind {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut entry.directory, false, "File");
                    ui.selectable_value(&mut entry.directory, true, "Folder");
                });
            }
            let parent = entry
                .parent
                .strip_prefix(&self.project.root)
                .unwrap_or(&entry.parent);
            let label = if parent.as_os_str().is_empty() {
                ui.label("Path relative to the project folder")
            } else {
                ui.label(format!("Path relative to {}", parent.display()))
            };
            let input = ui
                .add(theme::text_field(&mut entry.path).desired_width(f32::INFINITY))
                .labelled_by(label.id);
            if std::mem::take(&mut entry.focus) {
                input.request_focus();
            }
            if let Some(error) = &entry.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            dialog::footer(ui, |ui| {
                let enabled = !entry.path.trim().is_empty();
                create = theme::primary_action(ui, enabled, "Create").clicked()
                    || enabled
                        && input.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                cancel = ui.add(theme::action_button("Cancel")).clicked();
            });
        });
        if create {
            match create_entry(
                &self.project.root,
                &entry.parent,
                Path::new(entry.path.trim()),
                entry.directory,
            ) {
                Ok(path) => {
                    self.tree.refresh();
                    self.tree.reveal(&self.project.root, &path);
                    if !entry.directory {
                        let result = self.editor.open(&path);
                        self.record_error("Couldn’t open new file", result);
                    }
                    self.new_entry = None;
                }
                Err(error) => entry.error = Some(error.to_string()),
            }
        } else if cancel || response.should_close() {
            self.new_entry = None;
        }
    }

    fn close_dialog(&mut self, ctx: &egui::Context) -> bool {
        if !self.close_confirmation {
            return false;
        }
        if self.close_after_formatting
            && !self.editor.autosaving()
            && !self.formatting_before_upload()
        {
            self.close_after_formatting = false;
            if self.error.is_none() && !self.editor.has_dirty() {
                return true;
            }
        }
        let mut close = false;
        let response = dialog::show(ctx, egui::Id::new("close-workspace"), 480.0, |ui| {
            dialog::heading(ui, format!("Close {}?", self.project.name));
            if self.editor.has_dirty() || self.developer_tools.dirty() || self.edit_menu_dirty() {
                ui.label("This project has unsaved files.");
            }
            if self.git.has_unsaved_drafts() {
                ui.label("Closing the window discards unsaved Git merge and review drafts.");
            }
            if self.git.has_cancellable_task() {
                ui.label("Closing the window cancels the active Git task.");
            }
            if self.project_tools.busy() {
                ui.label("Waiting for the project file operation to finish.");
            }
            if self.tasks.iter().any(Runner::is_running)
                || self.runs.running()
                || self.language_tools.creating_python()
                || self.workflows.running()
                || self.developer_tools.running()
            {
                ui.label("Closing the window stops active tasks.");
            }
            if self.terminal.is_running() {
                ui.label("Closing the window ends the terminal session.");
            }
            if self.debugger.active() {
                ui.label("Closing the window disconnects the debugger.");
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if self.close_after_formatting {
                ui.label("Finishing saves and formatting before closing.");
            }
            dialog::footer(ui, |ui| {
                let dirty = self.editor.has_dirty()
                    || self.developer_tools.dirty()
                    || self.edit_menu_dirty();
                if self.close_after_formatting {
                    if ui.add(theme::action_button("Cancel")).clicked() {
                        self.close_after_formatting = false;
                        self.close_confirmation = false;
                    }
                } else if dirty {
                    if theme::primary_action(ui, true, "Save and Close").clicked() {
                        let result = self.save_with_tools(ctx, true);
                        if self.record_error("Couldn’t save files", result).is_some() {
                            self.close_after_formatting =
                                self.editor.autosaving() || self.formatting_before_upload();
                            close = !self.close_after_formatting;
                        }
                    }
                    if ui.add(theme::action_button("Cancel")).clicked() {
                        self.close_confirmation = false;
                    }
                    if ui
                        .add(theme::action_button("Discard Edits and Close"))
                        .clicked()
                    {
                        close = true;
                    }
                } else {
                    if theme::primary_action(ui, true, "Cancel").clicked() {
                        self.close_confirmation = false;
                    }
                    close = ui.add(theme::action_button("Close Project")).clicked();
                }
            });
        });
        if response.should_close() {
            self.close_after_formatting = false;
            self.close_confirmation = false;
        }
        close
    }
}

fn task_output_text(ui: &mut egui::Ui, key: egui::Id, task: &mut Runner) -> egui::Response {
    egui::ScrollArea::both()
        .id_salt(key)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .scroll_source(
            egui::scroll_area::ScrollSource::SCROLL_BAR
                | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
        )
        .show(ui, |ui| {
            // The hit area includes the blank space beside and below the log.
            let layout = egui::Layout::top_down_justified(egui::Align::Min)
                .with_main_justify(true)
                .with_main_align(egui::Align::Min);
            ui.scope_builder(egui::UiBuilder::new().id_salt(key).layout(layout), |ui| {
                task.display_output(ui)
            })
            .inner
        })
        .inner
}

fn task_output_menu(ui: &mut egui::Ui, task: &mut Runner, on_console: bool) -> bool {
    if on_console
        && let Some(selection) = task.selected_output()
        && ui
            .add(icons::button(ToolIcon::Copy, "Copy Selection"))
            .clicked()
    {
        ui.ctx().copy_text(selection.to_owned());
        ui.close();
    }
    let has_output = !task.output().is_empty();
    if ui
        .add_enabled(has_output, icons::button(ToolIcon::Copy, "Copy Output"))
        .clicked()
    {
        ui.ctx().copy_text(task.output().to_owned());
        ui.close();
    }
    if ui
        .add_enabled(has_output, icons::button(ToolIcon::Trash, "Clear Output"))
        .clicked()
    {
        task.clear();
        ui.close();
    }
    if ui
        .add_enabled(
            task.is_running(),
            icons::button(ToolIcon::Stop, "Stop Task"),
        )
        .clicked()
    {
        ui.close();
        return true;
    }
    false
}

fn task_index(kind: RunKind) -> usize {
    match kind {
        RunKind::Run => 0,
        RunKind::Build => 1,
        RunKind::Test => 2,
    }
}

fn task_tone(ui: &egui::Ui, state: TaskState) -> Color32 {
    match state {
        TaskState::Ready | TaskState::Stopped => ui.visuals().weak_text_color(),
        TaskState::Running => ui.visuals().hyperlink_color,
        TaskState::Stopping => ui.visuals().warn_fg_color,
        TaskState::Succeeded => crate::theme::colors(ui.ctx()).success,
        TaskState::Failed => ui.visuals().error_fg_color,
    }
}

fn task_lane(
    ui: &mut egui::Ui,
    kind: RunKind,
    state: TaskState,
    configured: bool,
    selected: bool,
) -> egui::Response {
    let status = match state {
        TaskState::Ready if configured => "Ready",
        TaskState::Ready => "No configuration",
        TaskState::Running => "Running",
        TaskState::Stopping => "Stopping",
        TaskState::Succeeded => match kind {
            RunKind::Run => "Finished",
            RunKind::Build => "Succeeded",
            RunKind::Test => "Passed",
        },
        TaskState::Failed => "Failed",
        TaskState::Stopped => "Stopped",
    };
    let painter = ui.painter();
    let label = painter.layout_no_wrap(
        kind.to_string(),
        egui::FontId::proportional(13.0),
        ui.visuals().text_color(),
    );
    let status_text = (state != TaskState::Ready).then(|| {
        painter.layout_no_wrap(
            status.into(),
            egui::FontId::proportional(11.0),
            task_tone(ui, state),
        )
    });
    let indicator_width = status_text
        .as_ref()
        .map_or(0.0, |text| text.size().x + 14.0);
    let (rect, response) = ui.allocate_exact_size(
        vec2(
            label.size().x + indicator_width + 20.0,
            theme::CONTROL_HEIGHT,
        ),
        egui::Sense::click(),
    );
    let painter = ui.painter();
    if selected || response.hovered() {
        painter.rect_filled(
            rect.shrink(1.0),
            5,
            if selected {
                ui.visuals().selection.bg_fill
            } else {
                ui.visuals().widgets.hovered.bg_fill
            },
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            3,
            Stroke::new(1.0_f32, ui.visuals().window_stroke.color),
            egui::StrokeKind::Inside,
        );
    }
    let text_y = rect.center().y - label.size().y * 0.5;
    let end_x = rect.left() + 10.0 + label.size().x;
    painter.galley(
        pos2(rect.left() + 10.0, text_y),
        label,
        ui.visuals().text_color(),
    );
    if let Some(state_label) = status_text {
        let tone = task_tone(ui, state);
        painter.circle_filled(pos2(end_x + 6.0, rect.center().y), 2.25, tone);
        painter.galley(
            pos2(end_x + 12.0, rect.center().y - state_label.size().y * 0.5),
            state_label,
            tone,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            selected,
            format!("{kind}, {status}"),
        )
    });
    response.on_hover_text(status)
}

fn format_elapsed(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{:.1}s", elapsed.as_secs_f64())
    }
}

fn icon_button(
    ui: &mut egui::Ui,
    icon: ToolIcon,
    label: &str,
    active: bool,
    indicator: Option<Color32>,
) -> egui::Response {
    sized_icon_button(
        ui,
        [32.0, theme::CONTROL_HEIGHT],
        icon,
        label,
        active,
        indicator,
    )
}

fn project_icon_button(ui: &mut egui::Ui, icon: ToolIcon, label: &str) -> egui::Response {
    sized_icon_button(
        ui,
        [theme::COMPACT_CONTROL_HEIGHT; 2],
        icon,
        label,
        false,
        None,
    )
}

fn sized_icon_button(
    ui: &mut egui::Ui,
    size: [f32; 2],
    icon: ToolIcon,
    label: &str,
    active: bool,
    indicator: Option<Color32>,
) -> egui::Response {
    let response = ui.add_sized(size, egui::Button::new("").frame(false));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    let painter = ui.painter();
    let hover = ui.ctx().animate_bool(
        response.id.with((ui.ctx().viewport_id(), "hover")),
        response.hovered(),
    );
    if active || hover > 0.0 {
        let fill = if active {
            ui.visuals().selection.bg_fill
        } else {
            ui.visuals().widgets.hovered.bg_fill.gamma_multiply(hover)
        };
        painter.rect_filled(response.rect, 5, fill);
    }
    if active {
        let edge = response.rect.left() + 1.0;
        painter.line_segment(
            [
                pos2(edge, response.rect.top() + 6.0),
                pos2(edge, response.rect.bottom() - 6.0),
            ],
            Stroke::new(2.0_f32, ui.visuals().hyperlink_color),
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            response.rect,
            5,
            Stroke::new(1.0_f32, ui.visuals().hyperlink_color),
            egui::StrokeKind::Inside,
        );
    }
    let color = match (response.enabled(), active, icon) {
        (false, _, _) => ui.visuals().weak_text_color().gamma_multiply(0.45),
        (_, _, ToolIcon::Stop) => ui.visuals().error_fg_color,
        (_, true, _) | (_, _, ToolIcon::Run) => ui.visuals().hyperlink_color,
        _ => ui.visuals().weak_text_color(),
    };
    icons::paint(painter, icon, response.rect.center(), color);
    if let Some(color) = indicator {
        painter.circle_filled(response.rect.right_top() + vec2(-5.0, 5.0), 2.4, color);
    }
    response.on_hover_text(label)
}

fn sidebar_frame(ctx: &egui::Context) -> egui::Frame {
    tool_window_frame(ctx)
        .stroke(Stroke::NONE)
        .corner_radius(theme::PANEL_RADIUS)
}

fn tool_sidebar(ctx: &egui::Context, kind: &str, width: Option<f32>) -> egui::SidePanel {
    egui::SidePanel::left(egui::Id::new((
        ctx.viewport_id(),
        "workspace-side-tool",
        kind,
    )))
    .default_width(width.unwrap_or(240.0))
    .width_range(180.0..=(ctx.content_rect().width() * 0.42).clamp(180.0, 420.0))
    .show_separator_line(false)
    .frame(sidebar_frame(ctx))
}

struct NewEntry {
    parent: PathBuf,
    path: String,
    directory: bool,
    choose_kind: bool,
    error: Option<String>,
    focus: bool,
}

impl NewEntry {
    fn new(parent: PathBuf, directory: bool) -> Self {
        Self {
            parent,
            path: String::new(),
            directory,
            choose_kind: false,
            error: None,
            focus: true,
        }
    }
}

fn create_entry(
    root: &Path,
    folder: &Path,
    relative: &Path,
    directory: bool,
) -> io::Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Enter a path inside the project folder.",
        ));
    }
    let path = folder.join(relative);
    let parent = path
        .parent()
        .expect("a project-relative path always has a parent")
        .canonicalize()?;
    if !parent.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The parent folder is outside this project.",
        ));
    }
    let path = parent.join(path.file_name().expect("a relative entry has a name"));
    if directory {
        fs::create_dir(&path)?;
    } else {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
    }
    Ok(path)
}

struct ConfigDialog {
    items: Vec<ConfigForm>,
    selected: Option<usize>,
    config_stamp: Option<EntryStamp>,
    reveal_selected: bool,
    focus_name: bool,
    restore: bool,
    error: Option<String>,
}

struct ConfigForm {
    name: String,
    kind: RunKind,
    program: String,
    cwd: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    env_files: Vec<String>,
    inherit_env: bool,
    focus_env_path: bool,
    steps: LaunchSteps,
    #[cfg(target_os = "macos")]
    picker: Option<ConfigPathPicker>,
    #[cfg(target_os = "macos")]
    picker_error: Option<&'static str>,
}

#[cfg(target_os = "macos")]
struct ConfigPathPicker {
    directory: bool,
    result: std::sync::mpsc::Receiver<Option<PathBuf>>,
}

#[derive(Default)]
enum ConfigAction {
    #[default]
    None,
    Cancel,
    Save,
    Detect,
}

const DUPLICATE_CONFIG: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::D);

impl ConfigDialog {
    fn new(
        configs: &[RunConfig],
        workflows: &BTreeMap<String, LaunchSteps>,
        selected: usize,
        config_stamp: Option<EntryStamp>,
    ) -> Self {
        Self {
            items: configs
                .iter()
                .map(|config| ConfigForm {
                    program: config.program.clone(),
                    cwd: config.cwd.to_string_lossy().into_owned(),
                    args: config.args.clone(),
                    env: config.env.clone().into_iter().collect(),
                    env_files: config
                        .env_files
                        .iter()
                        .map(|path| path.to_string_lossy().into_owned())
                        .collect(),
                    inherit_env: config.inherit_env,
                    steps: workflows.get(&config.name).cloned().unwrap_or_default(),
                    ..ConfigForm::blank(config.name.clone(), config.kind)
                })
                .collect(),
            selected: (!configs.is_empty())
                .then_some(selected.min(configs.len().saturating_sub(1))),
            config_stamp,
            reveal_selected: true,
            focus_name: false,
            restore: false,
            error: None,
        }
    }

    fn configs(&self) -> Result<Vec<RunConfig>, String> {
        let mut names = HashSet::new();
        self.items
            .iter()
            .map(|config| {
                let name = config.name.trim();
                if name.is_empty() || config.program.trim().is_empty() {
                    return Err("Each configuration needs a name and a program.".into());
                }
                if !names.insert(name) {
                    return Err(format!("The configuration name {name} is already in use."));
                }
                let mut env = BTreeMap::new();
                for (key, value) in &config.env {
                    if key.is_empty() || key.contains(['=', '\0']) || value.contains('\0') {
                        return Err(format!("Check the environment variable entries in {name}."));
                    }
                    if env.insert(key.clone(), value.clone()).is_some() {
                        return Err(format!(
                            "The environment variable {key} appears twice in {name}."
                        ));
                    }
                }
                let env_files = config
                    .env_files
                    .iter()
                    .map(|path| {
                        if path.trim().is_empty() || path.contains('\0') {
                            return Err(format!("Check the environment file paths in {name}."));
                        }
                        Ok(PathBuf::from(path))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(RunConfig {
                    name: name.into(),
                    kind: config.kind,
                    program: config.program.clone(),
                    cwd: PathBuf::from(&config.cwd),
                    args: config.args.clone(),
                    env,
                    env_files,
                    inherit_env: config.inherit_env,
                })
            })
            .collect()
    }

    fn available_name(&self, base: &str) -> String {
        let names: HashSet<_> = self.items.iter().map(|item| item.name.trim()).collect();
        let mut name = base.to_owned();
        let mut suffix = 2;
        while names.contains(name.as_str()) {
            name = format!("{base} {suffix}");
            suffix += 1;
        }
        name
    }

    fn add(&mut self, form: ConfigForm) {
        self.selected = Some(self.items.len());
        self.items.push(form);
        self.reveal_selected = true;
        self.focus_name = true;
        self.error = None;
    }

    fn duplicate_selected(&mut self) {
        let Some(source) = self.selected.map(|index| &self.items[index]) else {
            return;
        };
        let name = source.name.trim();
        let name = self.available_name(&format!(
            "{} copy",
            if name.is_empty() { "Untitled" } else { name }
        ));
        self.add(ConfigForm {
            program: source.program.clone(),
            cwd: source.cwd.clone(),
            args: source.args.clone(),
            env: source.env.clone(),
            env_files: source.env_files.clone(),
            inherit_env: source.inherit_env,
            steps: source.steps.clone(),
            ..ConfigForm::blank(name, source.kind)
        });
    }

    fn configuration_list(&mut self, ui: &mut egui::Ui, width: f32, height: f32) {
        let palette = theme::colors(ui.ctx());
        egui::Frame::new()
            .fill(palette.inset)
            .stroke(Stroke::new(1.0_f32, palette.line))
            .corner_radius(6)
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(width - 22.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().button_padding.x = 8.0;
                    let mut add = None;
                    theme::menu_button(ui, "Add", |ui| {
                        for kind in TASK_KINDS {
                            if ui.button(format!("{kind} configuration")).clicked() {
                                add = Some(kind);
                                ui.close();
                            }
                        }
                    });
                    if let Some(kind) = add {
                        let name = self.available_name("New task");
                        self.add(ConfigForm::blank(name, kind));
                    }
                    let has_selection = self.selected.is_some();
                    let shortcut = ui.ctx().format_shortcut(&DUPLICATE_CONFIG);
                    if ui
                        .add_enabled(has_selection, egui::Button::new("Duplicate"))
                        .on_hover_text(format!("Duplicate selected configuration ({shortcut})"))
                        .clicked()
                    {
                        self.duplicate_selected();
                    }
                    if ui
                        .add_enabled(has_selection, egui::Button::new("Remove"))
                        .on_hover_text("Remove selected configuration")
                        .clicked()
                        && let Some(index) = self.selected
                    {
                        self.items.remove(index);
                        self.selected = self.items.len().checked_sub(1).map(|last| index.min(last));
                        self.reveal_selected = true;
                        self.focus_name = false;
                        self.error = None;
                    }
                });
                ui.separator();

                let reveal = std::mem::take(&mut self.reveal_selected);
                let toolbar_height = ui.next_widget_position().y - ui.max_rect().top();
                let list_height = (height - 22.0 - toolbar_height).max(24.0);
                egui::ScrollArea::vertical()
                    .id_salt("configuration-list")
                    .max_height(list_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.items.is_empty() {
                            ui.weak("No configurations");
                        }
                        ui.spacing_mut().item_spacing.y = 3.0;
                        for kind in TASK_KINDS {
                            let mut group = self
                                .items
                                .iter()
                                .enumerate()
                                .filter(|(_, form)| form.kind == kind)
                                .peekable();
                            if group.peek().is_none() {
                                continue;
                            }
                            ui.add_space(5.0);
                            ui.label(egui::RichText::new(kind.to_string()).small().strong());
                            for (index, form) in group {
                                let label = if form.name.trim().is_empty() {
                                    "Untitled"
                                } else {
                                    &form.name
                                };
                                let selected = self.selected == Some(index);
                                let row = ui
                                    .push_id(index, |ui| {
                                        ui.add(
                                            egui::Button::selectable(selected, label)
                                                .truncate()
                                                .min_size(vec2(ui.available_width(), 26.0)),
                                        )
                                    })
                                    .inner
                                    .on_hover_text(label);
                                row.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::SelectableLabel,
                                        ui.is_enabled(),
                                        selected,
                                        label,
                                    )
                                });
                                if row.clicked() {
                                    self.selected = Some(index);
                                    self.error = None;
                                }
                                if selected && reveal {
                                    row.scroll_to_me(None);
                                }
                            }
                        }
                    });
            });
    }

    fn settings(&mut self, ui: &mut egui::Ui, root: &Path, height: f32) {
        let Some(index) = self.selected else {
            ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                ui.weak("Add a configuration to set up a task.");
            });
            return;
        };
        let names: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .filter(|(candidate, item)| *candidate != index && !item.name.trim().is_empty())
            .map(|(_, item)| item.name.trim().to_owned())
            .collect();
        let focus_name = std::mem::take(&mut self.focus_name);
        egui::ScrollArea::vertical()
            .max_height(height)
            .auto_shrink([false, false])
            .id_salt(("configuration-settings", index))
            .show(ui, |ui| self.items[index].ui(ui, root, &names, focus_name));
    }

    fn ui(&mut self, ui: &mut egui::Ui, root: &Path) -> ConfigAction {
        #[cfg(target_os = "macos")]
        for item in &mut self.items {
            item.poll_picker(root);
        }
        if ui.memory(|memory| memory.allows_interaction(ui.layer_id()))
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|input| input.consume_shortcut(&DUPLICATE_CONFIG))
        {
            self.duplicate_selected();
        }
        dialog::heading(ui, "Task Configurations");
        let reserve = if self.error.is_some() { 106.0 } else { 64.0 };
        let height = dialog::remaining_height(ui, reserve).clamp(146.0, 620.0);
        let width = ui.available_width();
        if width >= 635.0 {
            ui.allocate_ui_with_layout(
                vec2(width, height),
                egui::Layout::left_to_right(egui::Align::Min),
                |ui| {
                    let vertical = egui::Layout::top_down(egui::Align::Min);
                    ui.allocate_ui_with_layout(vec2(224.0, height), vertical, |ui| {
                        self.configuration_list(ui, 224.0, height);
                    });
                    ui.add_space(8.0);
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), height),
                        vertical,
                        |ui| {
                            self.settings(ui, root, height);
                        },
                    );
                },
            );
        } else {
            let list_height = (height * 0.36).clamp(96.0, 175.0);
            ui.allocate_ui(vec2(width, list_height), |ui| {
                self.configuration_list(ui, width, list_height);
            });
            let settings_height = (height - list_height - ui.spacing().item_spacing.y).max(50.0);
            ui.allocate_ui(vec2(width, settings_height), |ui| {
                self.settings(ui, root, settings_height);
            });
        }

        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let mut action = ConfigAction::None;
        #[cfg(target_os = "macos")]
        let can_save = self.items.iter().all(|item| item.picker.is_none());
        #[cfg(not(target_os = "macos"))]
        let can_save = true;
        dialog::footer(ui, |ui| {
            if theme::primary_action(ui, can_save, "Save").clicked() {
                action = ConfigAction::Save;
            }
            if ui.add(theme::action_button("Cancel")).clicked() {
                action = ConfigAction::Cancel;
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if ui.button("Use Detected Configurations").clicked() {
                    action = ConfigAction::Detect;
                }
            });
        });
        action
    }
}

impl ConfigForm {
    fn blank(name: String, kind: RunKind) -> Self {
        Self {
            name,
            kind,
            program: String::new(),
            cwd: ".".into(),
            args: Vec::new(),
            env: Vec::new(),
            env_files: Vec::new(),
            inherit_env: true,
            focus_env_path: false,
            steps: LaunchSteps::default(),
            #[cfg(target_os = "macos")]
            picker: None,
            #[cfg(target_os = "macos")]
            picker_error: None,
        }
    }

    fn cargo_options(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Cargo options", |ui| {
            let toolchain = self
                .env
                .iter()
                .position(|(key, _)| key == "RUSTUP_TOOLCHAIN");
            let mut channel = toolchain.map_or_else(String::new, |index| self.env[index].1.clone());
            ui.horizontal(|ui| {
                ui.label("Toolchain");
                if ui
                    .text_edit_singleline(&mut channel)
                    .on_hover_text("Leave blank to use the project toolchain")
                    .changed()
                {
                    if let Some(index) = toolchain {
                        if channel.is_empty() {
                            self.env.remove(index);
                        } else {
                            self.env[index].1 = channel;
                        }
                    } else if !channel.is_empty() {
                        self.env.push(("RUSTUP_TOOLCHAIN".into(), channel));
                    }
                }
            });
            let mut features = cargo_feature_argument(&self.args)
                .map_or_else(String::new, |(_, _, value)| value.to_owned());
            ui.horizontal(|ui| {
                ui.label("Features");
                if ui
                    .text_edit_singleline(&mut features)
                    .on_hover_text("Enter comma-separated Cargo features")
                    .changed()
                {
                    if let Some((index, count, _)) = cargo_feature_argument(&self.args) {
                        self.args.drain(index..index + count);
                    }
                    if !features.is_empty() {
                        let end = cargo_option_end(&self.args);
                        self.args.insert(end, format!("--features={features}"));
                    }
                }
            });
            for (label, flag) in [
                ("All features", "--all-features"),
                ("Disable default features", "--no-default-features"),
            ] {
                let end = cargo_option_end(&self.args);
                let index = self.args[..end].iter().position(|arg| arg == flag);
                let mut enabled = index.is_some();
                if ui.checkbox(&mut enabled, label).changed() {
                    if let Some(index) = index {
                        self.args.remove(index);
                    } else if enabled {
                        self.args.insert(end, flag.into());
                    }
                }
            }
        });
    }

    #[cfg(target_os = "macos")]
    fn poll_picker(&mut self, root: &Path) {
        use std::sync::mpsc::TryRecvError;

        let Some(picker) = &self.picker else { return };
        match picker.result.try_recv() {
            Ok(Some(path)) => {
                let path = path.strip_prefix(root).unwrap_or(&path);
                if let Some(path) = path.to_str() {
                    if picker.directory {
                        self.cwd = if path.is_empty() { "." } else { path }.to_owned();
                    } else if !self.env_files.iter().any(|existing| existing == path) {
                        self.env_files.push(path.to_owned());
                    }
                } else {
                    self.picker_error = Some("The selected path contains unsupported characters.");
                }
            }
            Ok(None) | Err(TryRecvError::Disconnected) => (),
            Err(TryRecvError::Empty) => return,
        }
        self.picker = None;
    }

    #[cfg(target_os = "macos")]
    fn browse_path(&mut self, ui: &mut egui::Ui, root: &Path, directory: bool) {
        let label = if directory {
            "Choose working folder"
        } else {
            "Choose environment file"
        };
        if ui
            .add_enabled(self.picker.is_none(), egui::Button::new("Browse…").small())
            .on_hover_text(label)
            .clicked()
        {
            self.picker = app::pick_path_in(ui.ctx(), directory, Some(root), !directory)
                .map(|result| ConfigPathPicker { directory, result });
            self.picker_error = self
                .picker
                .is_none()
                .then_some("Couldn’t open the file chooser.");
        }
    }

    fn environment_fields(&mut self, ui: &mut egui::Ui, _root: &Path) {
        ui.checkbox(
            &mut self.inherit_env,
            "Include parent environment variables",
        );
        ui.horizontal(|ui| {
            ui.strong("Environment files").on_hover_text(
                "Paths are relative to the project. Later files override earlier files.",
            );
            #[cfg(target_os = "macos")]
            self.browse_path(ui, _root, false);
            if ui.small_button("Add file path").clicked() {
                self.env_files.push(String::new());
                self.focus_env_path = true;
            }
        });
        #[cfg(target_os = "macos")]
        if let Some(error) = self.picker_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }

        let mut remove = None;
        let mut reorder = None;
        let count = self.env_files.len();
        let focus = std::mem::take(&mut self.focus_env_path);
        for (index, path) in self.env_files.iter_mut().enumerate() {
            ui.push_id(("environment-file", index), |ui| {
                ui.horizontal(|ui| {
                    let field = ui.add(
                        theme::text_field(path)
                            .desired_width((ui.available_width() - 94.0).max(40.0))
                            .hint_text(".env"),
                    );
                    if focus && index + 1 == count {
                        field.request_focus();
                        ui.scroll_to_rect(field.rect, None);
                    }
                    if ui
                        .add_enabled(index > 0, egui::Button::new("↑").small())
                        .on_hover_text("Move environment file up")
                        .clicked()
                    {
                        reorder = Some((index, index - 1));
                    }
                    if ui
                        .add_enabled(index + 1 < count, egui::Button::new("↓").small())
                        .on_hover_text("Move environment file down")
                        .clicked()
                    {
                        reorder = Some((index, index + 1));
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text("Remove environment file")
                        .clicked()
                    {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some((from, to)) = reorder {
            self.env_files.swap(from, to);
        }
        if let Some(index) = remove {
            self.env_files.remove(index);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, root: &Path, names: &[String], focus_name: bool) {
        let name = ui.strong("Name");
        let id = ui.make_persistent_id("configuration-name");
        if focus_name {
            ui.memory_mut(|memory| memory.request_focus(id));
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::default(),
                    egui::text::CCursor::new(self.name.chars().count()),
                )));
            state.store(ui.ctx(), id);
        }
        let name_field = ui
            .add(
                theme::text_field(&mut self.name)
                    .id(id)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(name.id);
        if focus_name {
            name_field.scroll_to_me(None);
        }

        ui.separator();
        ui.strong("Execution");
        let field_width = (ui.available_width() - 112.0).max(100.0);
        egui::Grid::new("task-execution")
            .num_columns(2)
            .spacing([14.0, 7.0])
            .show(ui, |ui| {
                let kind = ui.label("Type");
                egui::ComboBox::from_id_salt("task-type")
                    .selected_text(self.kind.to_string())
                    .width(field_width)
                    .show_ui(ui, |ui| {
                        for kind in TASK_KINDS {
                            ui.selectable_value(&mut self.kind, kind, kind.to_string());
                        }
                    })
                    .response
                    .labelled_by(kind.id);
                ui.end_row();
                let program = ui.label("Program");
                ui.add(
                    theme::text_field(&mut self.program)
                        .desired_width(field_width - theme::INPUT_MARGIN.sum().x)
                        .hint_text("e.g. cargo"),
                )
                .labelled_by(program.id);
                ui.end_row();
                let cwd = ui
                    .label("Working folder")
                    .on_hover_text("Use an absolute path or a path relative to the project.");
                ui.horizontal(|ui| {
                    ui.add(
                        theme::text_field(&mut self.cwd)
                            .desired_width(
                                field_width
                                    - theme::INPUT_MARGIN.sum().x
                                    - if cfg!(target_os = "macos") { 80.0 } else { 0.0 },
                            )
                            .hint_text("Project root"),
                    )
                    .labelled_by(cwd.id);
                    #[cfg(target_os = "macos")]
                    self.browse_path(ui, root, true);
                });
                ui.end_row();
            });
        if Path::new(&self.program)
            .file_stem()
            .and_then(|name| name.to_str())
            == Some("cargo")
        {
            self.cargo_options(ui);
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Arguments").strong());
            if ui.small_button("Add argument").clicked() {
                self.args.push(String::new());
            }
        });
        let mut remove = None;
        for (index, argument) in self.args.iter_mut().enumerate() {
            ui.push_id(("argument", index), |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        theme::text_field(argument)
                            .desired_width((ui.available_width() - 48.0).max(40.0))
                            .hint_text("Argument"),
                    );
                    if ui
                        .small_button("×")
                        .on_hover_text("Remove argument")
                        .clicked()
                    {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            self.args.remove(index);
        }
        ui.separator();
        ui.strong("Environment");
        self.environment_fields(ui, root);
        ui.horizontal(|ui| {
            ui.strong("Environment variables")
                .on_hover_text("These values override variables loaded from files.");
            if ui.small_button("Add variable").clicked() {
                self.env.push((String::new(), String::new()));
            }
        });
        let mut remove = None;
        for (index, (key, value)) in self.env.iter_mut().enumerate() {
            ui.push_id(("environment", index), |ui| {
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 72.0).max(80.0);
                    ui.add(
                        theme::text_field(key)
                            .desired_width(width * 0.36)
                            .hint_text("Name"),
                    );
                    ui.add(
                        theme::text_field(value)
                            .desired_width(width * 0.64)
                            .hint_text("Value"),
                    );
                    if ui
                        .small_button("×")
                        .on_hover_text("Remove environment variable")
                        .clicked()
                    {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            self.env.remove(index);
        }
        ui.separator();
        launch_step_fields(ui, "Before launch", &mut self.steps.before, names);
        launch_step_fields(ui, "Launch in parallel", &mut self.steps.parallel, names);
    }
}

fn cargo_option_end(args: &[String]) -> usize {
    args.iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len())
}

fn cargo_feature_argument(args: &[String]) -> Option<(usize, usize, &str)> {
    let args = &args[..cargo_option_end(args)];
    for (index, arg) in args.iter().enumerate() {
        if let Some(value) = arg.strip_prefix("--features=") {
            return Some((index, 1, value));
        }
        if matches!(arg.as_str(), "--features" | "-F")
            && let Some(value) = args.get(index + 1)
        {
            return Some((index, 2, value));
        }
    }
    None
}

fn launch_step_fields(ui: &mut egui::Ui, label: &str, steps: &mut Vec<String>, names: &[String]) {
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            ui.strong(label);
            egui::ComboBox::from_id_salt("add")
                .selected_text("Add configuration")
                .show_ui(ui, |ui| {
                    for name in names {
                        if ui.selectable_label(false, name).clicked() {
                            steps.push(name.clone());
                        }
                    }
                });
        });
        let mut remove = None;
        for index in 0..steps.len() {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&steps[index]);
                    if index > 0 && ui.small_button("↑").on_hover_text("Move earlier").clicked() {
                        steps.swap(index - 1, index);
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text("Remove launch step")
                        .clicked()
                    {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            steps.remove(index);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_blur_saves_modified_files_and_keeps_conflicts_and_newer_edits() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let root = workspace.project.root.clone();
        let saved = root.join("saved.txt");
        let conflict = root.join("conflict.txt");
        let edited = root.join("edited.txt");
        let paths = vec![saved.clone(), conflict.clone(), edited.clone()];
        for path in &paths {
            fs::write(path, "original")?;
            workspace.editor.open(path)?;
        }
        workspace
            .editor
            .stage_changes(&root, paths, |_, _| Ok("on blur".into()))?;
        fs::write(&conflict, "external change")?;

        let ctx = egui::Context::default();
        // Inspect the queued save before a second layout pass can poll it.
        ctx.options_mut(|options| options.max_passes = std::num::NonZeroUsize::MIN);
        let mut artwork = ArtworkCache::default();
        let mut frame = |workspace: &mut Workspace, focused, events| {
            let _ = ctx.run(
                egui::RawInput {
                    focused,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    assert!(!workspace.ui(ctx, &mut artwork));
                    workspace.autosave_on_blur(ctx, true);
                },
            );
        };
        frame(&mut workspace, true, vec![egui::Event::WindowFocused(true)]);
        assert_eq!(fs::read_to_string(&saved)?, "original");
        frame(
            &mut workspace,
            false,
            vec![egui::Event::WindowFocused(false)],
        );
        // Loading project trust can defer the request beyond the blur frame.
        let deadline = Instant::now() + Duration::from_secs(5);
        while workspace.autosave_requested {
            assert!(Instant::now() < deadline, "autosave stayed queued");
            frame(&mut workspace, false, vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(workspace.editor.autosaving());
        workspace
            .editor
            .stage_changes(&root, vec![edited.clone()], |_, _| Ok("newer edit".into()))?;
        assert_eq!(
            workspace.editor.save_path(&edited).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while workspace.editor.autosaving() {
            assert!(Instant::now() < deadline, "autosave did not finish");
            frame(&mut workspace, false, vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fs::read_to_string(&saved)?, "on blur");
        assert!(!workspace.editor.resource_is_dirty(&saved));
        assert_eq!(fs::read_to_string(&conflict)?, "external change");
        assert_eq!(workspace.editor.code_source(&conflict)?, "on blur");
        assert!(workspace.editor.resource_is_dirty(&conflict));
        assert!(
            workspace
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("conflict.txt")
        );
        assert_eq!(fs::read_to_string(&edited)?, "on blur");
        assert_eq!(workspace.editor.code_source(&edited)?, "newer edit");
        assert!(workspace.editor.resource_is_dirty(&edited));
        workspace.editor.save_path(&edited)?;
        assert_eq!(fs::read_to_string(&edited)?, "newer edit");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn run_output_paints_colors_and_copies_selected_plain_text() -> io::Result<()> {
        check_output_color_and_copy(RunKind::Run)
    }

    #[cfg(unix)]
    #[test]
    fn build_output_paints_colors_and_copies_selected_plain_text() -> io::Result<()> {
        check_output_color_and_copy(RunKind::Build)
    }

    #[cfg(unix)]
    #[test]
    fn test_output_paints_colors_and_copies_selected_plain_text() -> io::Result<()> {
        check_output_color_and_copy(RunKind::Test)
    }

    #[cfg(unix)]
    fn check_output_color_and_copy(kind: RunKind) -> io::Result<()> {
        fn has_color(shape: &egui::Shape, word: &str, color: Color32) -> bool {
            match shape {
                egui::Shape::Text(text) => {
                    let job = &text.galley.job;
                    job.sections.iter().any(|section| {
                        section.format.color == color
                            && job.text[section.byte_range.clone()].contains(word)
                    })
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().any(|shape| has_color(shape, word, color))
                }
                _ => false,
            }
        }

        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let source = project.path().join("source.txt");
        fs::write(&source, "editor text\n")?;
        workspace.editor.open(&source)?;
        workspace.project.configs = vec![RunConfig {
            name: format!("{kind} color fixture"),
            kind,
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                r#"if [ "$FORCE_COLOR" = 1 ] && [ -z "$NO_COLOR" ]; then
                    printf '\033[32mstdout\033[0m\n'
                    printf '\033[31mstderr\033[0m\n' >&2
                else
                    printf 'Color was not requested\n'
                fi"#
                .into(),
            ],
            cwd: PathBuf::new(),
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: false,
        }];
        workspace.start_kind(kind);
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let mut artwork = ArtworkCache::default();
        let project_viewport = workspace.viewport_id();
        let viewports = egui::ViewportIdMap::from_iter([
            (egui::ViewportId::ROOT, egui::ViewportInfo::default()),
            (project_viewport, egui::ViewportInfo::default()),
        ]);
        let mut frame = |workspace: &mut Workspace, events, modifiers| {
            ctx.run(
                egui::RawInput {
                    viewport_id: project_viewport,
                    viewports: viewports.clone(),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 750.0),
                    )),
                    events,
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            )
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let output = loop {
            let frame = frame(&mut workspace, vec![], egui::Modifiers::NONE);
            if workspace
                .console_runner(workspace.viewed_output())
                .is_some_and(|task| !task.is_running())
            {
                break frame;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(workspace.output_kind, kind);
        let task = workspace.console_runner(workspace.viewed_output()).unwrap();
        assert_eq!(task.state(), TaskState::Succeeded, "{}", task.status());
        let mut lines: Vec<_> = task.output().lines().collect();
        lines.sort_unstable();
        assert_eq!(lines, ["stderr", "stdout"]);
        let palette = theme::colors(&ctx);
        for (word, color) in [("stdout", palette.success), ("stderr", palette.error)] {
            assert!(
                output
                    .shapes
                    .iter()
                    .any(|shape| has_color(&shape.shape, word, color))
            );
        }
        let log = task.output().to_owned();
        let point = |index| {
            output
                .shapes
                .iter()
                .find_map(|clipped| {
                    let egui::Shape::Text(text) = &clipped.shape else {
                        return None;
                    };
                    (text.galley.text() == log).then(|| {
                        let cursor = egui::text::CCursor::new(index);
                        text.pos + text.galley.pos_from_cursor(cursor).center().to_vec2()
                    })
                })
                .expect("console text")
        };
        let from = point(2);
        // Drag beyond the last glyph, as when selecting through the end of a line.
        let to = point(13) + vec2(60.0, 0.0);
        let no_mods = egui::Modifiers::NONE;
        let pointer = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: no_mods,
        };
        let primary = egui::PointerButton::Primary;
        let secondary = egui::PointerButton::Secondary;
        frame(&mut workspace, vec![], no_mods);
        frame(
            &mut workspace,
            vec![
                egui::Event::PointerMoved(from),
                pointer(from, primary, true),
            ],
            no_mods,
        );
        let drag = frame(&mut workspace, vec![egui::Event::PointerMoved(to)], no_mods);
        assert_eq!(drag.platform_output.cursor_icon, egui::CursorIcon::Text);
        frame(&mut workspace, vec![pointer(to, primary, false)], no_mods);
        // The Projects window and other project windows can repaint between input events.
        let _ = ctx.run(
            egui::RawInput {
                viewports: viewports.clone(),
                focused: false,
                ..Default::default()
            },
            |_| {},
        );
        let command = egui::Modifiers::COMMAND;
        let copied = frame(&mut workspace, vec![egui::Event::Copy], command);
        let expected = vec![egui::OutputCommand::CopyText(log[2..13].into())];
        assert_eq!(copied.platform_output.commands, expected);

        frame(&mut workspace, vec![pointer(to, secondary, true)], no_mods);
        frame(&mut workspace, vec![pointer(to, secondary, false)], no_mods);
        let menu = frame(&mut workspace, vec![], no_mods);
        let copy_selection = menu
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "Copy Selection" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Copy Selection context menu item");
        frame(
            &mut workspace,
            vec![
                egui::Event::PointerMoved(copy_selection),
                pointer(copy_selection, primary, true),
            ],
            no_mods,
        );
        let copied = frame(
            &mut workspace,
            vec![pointer(copy_selection, primary, false)],
            no_mods,
        );
        assert_eq!(copied.platform_output.commands, expected);

        frame(
            &mut workspace,
            vec![
                egui::Event::PointerMoved(from),
                pointer(from, primary, true),
            ],
            no_mods,
        );
        frame(&mut workspace, vec![pointer(from, primary, false)], no_mods);
        frame(
            &mut workspace,
            vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: Some(egui::Key::A),
                pressed: true,
                repeat: false,
                modifiers: command,
            }],
            command,
        );
        let copied = frame(&mut workspace, vec![egui::Event::Copy], command);
        assert!(
            copied
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(log))
        );
        Ok(())
    }

    #[test]
    fn completion_keys_insert_replace_and_dismiss_document_suggestions() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let path = project.path().join("notes.txt");
        fs::write(&path, "accountName\naccTail\n")?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        workspace.editor.open(&path)?;
        workspace.editor.jump_to_line(Position {
            line: 1,
            character: 3,
        });
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::apply_style(&ctx);
        let mut artwork = ArtworkCache::default();
        let mut render = |workspace: &mut Workspace, events, modifiers| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(900.0, 650.0),
                    )),
                    events,
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            )
        };
        let key = |key, modifiers, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        let no_mods = egui::Modifiers::NONE;
        let ctrl = egui::Modifiers::CTRL;
        let mut press = |workspace: &mut Workspace, key_code: Option<egui::Key>, mods| {
            render(
                workspace,
                key_code
                    .into_iter()
                    .flat_map(|code| [key(code, mods, true), key(code, mods, false)])
                    .collect(),
                mods,
            )
        };
        let text = |workspace: &Workspace| workspace.editor.active_document().unwrap().text.clone();
        let suggestion = |output: egui::FullOutput| {
            output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some("accountName, In this file"))
                        .then(|| node.bounds())
                        .flatten()
                })
                .map(|r| egui::pos2(((r.x0 + r.x1) * 0.5) as f32, ((r.y0 + r.y1) * 0.5) as f32))
        };

        press(&mut workspace, None, no_mods);
        assert!(suggestion(press(&mut workspace, Some(egui::Key::Space), ctrl)).is_some());
        press(&mut workspace, Some(egui::Key::Enter), no_mods);
        assert_eq!(text(&workspace), "accountName\naccountNameTail\n");

        let platform_command = if cfg!(target_os = "macos") {
            egui::Modifiers::MAC_CMD
        } else {
            ctrl
        };
        press(
            &mut workspace,
            Some(egui::Key::Z),
            platform_command | egui::Modifiers::COMMAND,
        );
        assert_eq!(text(&workspace), "accountName\naccTail\n");
        workspace.editor.jump_to_line(Position {
            line: 1,
            character: 3,
        });
        press(&mut workspace, None, no_mods);
        assert!(suggestion(press(&mut workspace, Some(egui::Key::Space), ctrl)).is_some());
        press(&mut workspace, Some(egui::Key::Tab), no_mods);
        assert_eq!(text(&workspace), "accountName\naccountName\n");

        workspace.editor.jump_to_line(Position {
            line: 2,
            character: 0,
        });
        render(&mut workspace, vec![], no_mods);
        render(
            &mut workspace,
            vec![egui::Event::Text("acc".into())],
            no_mods,
        );
        std::thread::sleep(std::time::Duration::from_millis(240));
        assert!(suggestion(render(&mut workspace, vec![], no_mods)).is_some());
        render(
            &mut workspace,
            vec![key(egui::Key::Escape, no_mods, true)],
            no_mods,
        );
        render(
            &mut workspace,
            vec![key(egui::Key::Enter, no_mods, true)],
            no_mods,
        );
        assert_eq!(text(&workspace), "accountName\naccountName\nacc\n");
        render(
            &mut workspace,
            vec![egui::Event::Text("acco".into())],
            no_mods,
        );
        std::thread::sleep(std::time::Duration::from_millis(240));
        let row = suggestion(render(&mut workspace, vec![], no_mods)).expect("completion row");
        for pressed in [true, false] {
            render(
                &mut workspace,
                vec![
                    egui::Event::PointerMoved(row),
                    egui::Event::PointerButton {
                        pos: row,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: no_mods,
                    },
                ],
                no_mods,
            );
        }
        assert_eq!(
            text(&workspace),
            "accountName\naccountName\nacc\naccountName"
        );
        assert_eq!(fs::read_to_string(path)?, "accountName\naccTail\n");
        Ok(())
    }

    #[test]
    fn preferences_applies_and_persists_a_preset() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let settings_path = project.path().join("test-editor-theme.json");
        let ctx = egui::Context::default();
        appearance_settings::install(&ctx, Some(settings_path.clone()), Vec::new());
        ctx.enable_accesskit();
        theme::apply_style(&ctx);
        let mut artwork = ArtworkCache::default();
        let render = |workspace: &mut Workspace, artwork: &mut ArtworkCache, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1000.0, 750.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, artwork);
                },
            )
        };
        let position = |output: &egui::FullOutput, label: &str| {
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("accessibility tree")
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (!node.is_disabled()
                        && [node.label(), node.value()]
                            .into_iter()
                            .flatten()
                            .any(|text| text.trim() == label))
                    .then(|| node.bounds())
                    .flatten()
                })
                .map(|r| pos2(((r.x0 + r.x1) * 0.5) as f32, ((r.y0 + r.y1) * 0.5) as f32))
        };
        let click = |workspace: &mut Workspace, artwork: &mut ArtworkCache, pos| {
            for pressed in [true, false] {
                render(
                    workspace,
                    artwork,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            render(workspace, artwork, vec![])
        };
        let initial = render(&mut workspace, &mut artwork, vec![]);
        let file = position(&initial, "File").expect("File menu");
        let menu = click(&mut workspace, &mut artwork, file);
        let preference = position(&menu, &format!("Preferences… {PREFERENCES_SHORTCUT}"))
            .expect("Preferences menu item");
        let mut dialog = click(&mut workspace, &mut artwork, preference);
        assert!(workspace.editor_settings_open());
        let deadline = Instant::now() + Duration::from_secs(5);
        let presets = loop {
            if let Some(pos) = position(&dialog, "Sill") {
                break pos;
            }
            assert!(Instant::now() < deadline, "preset selection unavailable");
            std::thread::sleep(Duration::from_millis(5));
            dialog = render(&mut workspace, &mut artwork, vec![]);
        };
        let menu = click(&mut workspace, &mut artwork, presets);
        let vibrant = position(&menu, "Graphite Vibrant").expect("Graphite Vibrant preset");
        let preview = click(&mut workspace, &mut artwork, vibrant);
        assert_eq!(workspace.editor.background(), Color32::from_rgb(25, 26, 28));
        let presets = position(&preview, "Graphite Vibrant").expect("previewed preset");
        let menu = click(&mut workspace, &mut artwork, presets);
        let light = position(&menu, "Islands Light").expect("Islands Light preset");
        let dialog = click(&mut workspace, &mut artwork, light);
        assert_eq!(workspace.editor.background(), Color32::WHITE);
        assert_eq!(
            appearance_settings::preferences(&ctx)
                .theme
                .palette
                .background,
            theme::SILL_EDITOR_PALETTE.background
        );
        let apply = position(&dialog, "Apply").expect("Apply preset");
        click(&mut workspace, &mut artwork, apply);
        let deadline = Instant::now() + Duration::from_secs(5);
        while workspace.editor.background() != Color32::WHITE {
            assert!(Instant::now() < deadline, "preset save did not finish");
            std::thread::sleep(Duration::from_millis(5));
            render(&mut workspace, &mut artwork, vec![]);
        }
        let themed = render(&mut workspace, &mut artwork, vec![]);
        assert_eq!(workspace.editor.background(), Color32::WHITE);
        let has_fill = |output: &egui::FullOutput, fill| {
            fn contains(shape: &egui::Shape, fill: Color32) -> bool {
                match shape {
                    egui::Shape::Rect(rect) => rect.fill == fill,
                    egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains(shape, fill)),
                    _ => false,
                }
            }
            output
                .shapes
                .iter()
                .any(|shape| contains(&shape.shape, fill))
        };
        let base_header = theme::colors(&ctx).header;
        let themed_header =
            theme::UiPalette::from_editor(workspace.theme_settings.palette(), false).header;
        assert_ne!(base_header, themed_header);
        assert!(has_fill(&initial, base_header));
        assert!(has_fill(&themed, themed_header));
        assert!(!has_fill(&themed, base_header));
        assert_eq!(
            ctx.style().visuals.panel_fill,
            theme::SILL_EDITOR_PALETTE.background
        );

        let other_project = tempfile::tempdir()?;
        let mut other = Workspace::new(Project::open(other_project.path())?);
        let other_frame = render(&mut other, &mut artwork, vec![]);
        assert!(has_fill(&other_frame, themed_header));
        assert_eq!(other.editor.background(), Color32::WHITE);

        let deadline = Instant::now() + Duration::from_secs(5);
        while appearance_settings::persisting(&ctx) {
            assert!(Instant::now() < deadline, "preset save did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&settings_path)?)?;
        assert_eq!(saved["theme"]["preset"], "islands_light");
        Ok(())
    }

    #[test]
    fn find_action_opens_editor_theme_and_escape_returns_to_the_source() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let source = project.path().join("example.rs");
        fs::write(&source, "fn main() {}\n")?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        workspace.editor.open(&source)?;
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let mut artwork = ArtworkCache::default();
        let mut render = |workspace: &mut Workspace, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(900.0, 650.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            );
        };
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let platform_command = if cfg!(target_os = "macos") {
            egui::Modifiers::MAC_CMD
        } else {
            egui::Modifiers::CTRL
        };
        let command_shift = platform_command | egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        render(&mut workspace, vec![]);
        render(&mut workspace, vec![key(egui::Key::A, command_shift)]);
        assert!(workspace.search.open);
        render(
            &mut workspace,
            vec![egui::Event::Text("color scheme".into())],
        );
        render(
            &mut workspace,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert!(workspace.editor_settings_open());
        assert!(!workspace.search.open);
        render(&mut workspace, vec![key(egui::Key::P, command_shift)]);
        assert!(!workspace.search.open);
        render(
            &mut workspace,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(!workspace.editor_settings_open());
        render(&mut workspace, vec![]);
        render(&mut workspace, vec![]);
        assert!(workspace.editor.active_document().unwrap().focused);
        Ok(())
    }

    #[test]
    fn inactive_window_only_defers_idle_frames() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let ctx = egui::Context::default();
        for _ in 0..3 {
            let _ = ctx.run(Default::default(), |_| {});
        }
        let mut run = |focused, events, should_defer| {
            let mut input = egui::RawInput {
                focused,
                events,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .focused = Some(focused);
            let _ = ctx.run(input, |ctx| {
                workspace.last_frame =
                    Some((Instant::now(), ctx.content_rect(), ctx.pixels_per_point()));
                assert_eq!(workspace.defer_inactive_frame(ctx), should_defer);
            });
        };
        run(false, vec![], true);
        run(false, vec![egui::Event::WindowFocused(false)], false);
        run(true, vec![], false);
        Ok(())
    }

    #[test]
    #[ignore = "manual workspace frame timing"]
    fn workspace_frame_timing() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        for n in 0..100 {
            let path = project.path().join(format!("module_{n}.rs"));
            fs::write(&path, "pub fn example() -> usize { 42 }\n".repeat(200))?;
            if n < 12 {
                workspace.editor.open(&path)?;
            }
        }
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let mut artwork = ArtworkCache::default();
        for batch in 0..4 {
            let start = Instant::now();
            for _ in 0..100 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(1130.0, 750.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        workspace.ui(ctx, &mut artwork);
                    },
                );
            }
            let frame = start.elapsed() / 100;
            eprintln!("batch {batch}: {frame:?}/frame");
            if batch > 0 {
                assert!(
                    frame < Duration::from_millis(100),
                    "Workspace frame regression {frame:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn narrow_toolbar_keeps_primary_controls_and_opens_task_configurations() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project
            .path()
            .join("A project with a long descriptive name for the toolbar");
        std::fs::create_dir(&root)?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        let mut artwork = ArtworkCache::default();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::apply_style(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(710.0, 450.0));
        let mut render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            )
        };
        let bounds = |output: egui::FullOutput, label: &str| {
            output
                .platform_output
                .accesskit_update
                .expect("accessibility tree")
                .nodes
                .into_iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label) || node.value() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .map(|r| {
                    egui::Rect::from_min_max(
                        pos2(r.x0 as f32, r.y0 as f32),
                        pos2(r.x1 as f32, r.y1 as f32),
                    )
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let menus = bounds(render(vec![]), "Edit");
        let configurations = bounds(render(vec![]), "No configurations");
        let run = bounds(render(vec![]), "Start selected configuration (Shift+F10)");
        let overflow = bounds(render(vec![]), "More Task Actions");
        assert!(screen.contains_rect(menus), "{menus:?}");
        for control in [configurations, run, overflow] {
            assert!(screen.contains_rect(control), "{control:?}");
            assert!(control.bottom() <= menus.top(), "{control:?} vs {menus:?}");
        }
        assert!(!configurations.intersects(run));
        let mut click = |pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![egui::Event::PointerMoved(pos), button(true)]);
            render(vec![button(false)]);
            render(vec![])
        };
        let menu = click(overflow.center());
        let configure = bounds(menu, "Configure Tasks…");
        click(configure.center());
        assert!(workspace.configuration.is_some());
        Ok(())
    }

    #[test]
    fn missing_session_does_not_reset_a_new_projects_sidebar() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        workspace.navigation_tools = navigation_tools::ProjectNavigation::with_storage(
            &workspace.project.root,
            Some(project.path().join("missing.json")),
        );
        workspace.side_widths[0] = Some(190.);
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        while workspace.navigation_tools.restoring() {
            workspace.poll_navigation_state(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(workspace.side_widths[0], Some(190.));
        Ok(())
    }

    #[test]
    fn project_sidebar_stays_narrow_when_searching_after_resize() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let mut artwork = ArtworkCache::default();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::apply_style(&ctx);
        let mut render = |events| {
            let mut editor_left = 0.0;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(710.0, 450.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                    editor_left = ctx.available_rect().left();
                },
            );
            (editor_left, output)
        };

        let initial_edge = render(vec![]).0;
        let handle = pos2(initial_edge - 1.0, 300.0);
        let target = pos2(handle.x - 100.0, handle.y);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(vec![
            egui::Event::PointerMoved(handle),
            button(handle, true),
        ]);
        render(vec![egui::Event::PointerMoved(target)]);
        let shrunk_edge = render(vec![button(target, false)]).0;
        assert_eq!(shrunk_edge, 44.0 + 180.0, "rail and minimum sidebar width");

        let (_, output) = render(vec![]);
        let bounds = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::Button
                    && node.label() == Some("Find file by name"))
                .then(|| node.bounds())
                .flatten()
                .filter(|bounds| bounds.x1 < f64::from(shrunk_edge))
            })
            .expect("project file search");
        let search = pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        render(vec![
            egui::Event::PointerMoved(search),
            button(search, true),
        ]);
        render(vec![button(search, false)]);
        let (_, typed) = render(vec![egui::Event::Text("example".into())]);
        assert!(
            typed
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some("example"))
        );
        let queried_edge = render(vec![]).0;
        assert!((queried_edge - shrunk_edge).abs() < 1.0, "{queried_edge}");
        Ok(())
    }

    #[test]
    fn main_menus_switch_on_hover_after_one_is_opened() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(project.path())?);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::apply_style(&ctx);
        let labels = ["File", "Edit", "View"];
        let render = |workspace: &mut Workspace, events| {
            let mut ids = [egui::Id::NULL; 3];
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(640.0, 480.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ids = labels.map(|label| ui.make_persistent_id(("main-menu", label)));
                            workspace.menu_bar(ui);
                        });
                    });
                },
            );
            (output, ids)
        };
        let (initial, ids) = render(&mut workspace, vec![]);
        let nodes = initial.platform_output.accesskit_update.unwrap().nodes;
        let buttons = labels.map(|label| {
            nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .expect("toolbar button bounds")
        });
        for bounds in &buttons[1..] {
            assert!((bounds.height() - buttons[0].height()).abs() < 0.1);
        }
        let positions = buttons.map(|bounds| {
            pos2(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            )
        });
        let open = || ids.map(|id| egui::Popup::is_id_open(&ctx, id));
        render(
            &mut workspace,
            vec![egui::Event::PointerMoved(positions[1])],
        );
        assert_eq!(open(), [false, false, false]);

        for pressed in [true, false] {
            render(
                &mut workspace,
                vec![
                    egui::Event::PointerMoved(positions[0]),
                    egui::Event::PointerButton {
                        pos: positions[0],
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(open(), [true, false, false]);

        for index in [1, 2, 0] {
            render(
                &mut workspace,
                vec![egui::Event::PointerMoved(positions[index])],
            );
            assert_eq!(open(), std::array::from_fn(|menu| menu == index));
        }
        render(
            &mut workspace,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(open(), [false, false, false]);
        render(
            &mut workspace,
            vec![egui::Event::PointerMoved(positions[2])],
        );
        assert_eq!(open(), [false, false, false]);
        Ok(())
    }

    #[test]
    fn creates_entries_inside_the_clicked_project_folder() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let root = base.join("project");
        let folder = root.join("src");
        fs::create_dir_all(&folder)?;

        let nested = create_entry(&root, &folder, Path::new("nested"), true)?;
        let file = create_entry(&root, &folder, Path::new("nested/new.txt"), false)?;
        assert_eq!(nested, folder.join("nested"));
        assert_eq!(file, nested.join("new.txt"));
        assert!(file.is_file());

        let outside = base.join("outside.txt");
        assert!(create_entry(&root, &folder, &outside, false).is_err());
        assert!(create_entry(&root, &folder, Path::new("../../outside.txt"), false).is_err());
        assert!(create_entry(&root, &base, Path::new("outside.txt"), false).is_err());
        assert!(!outside.exists());
        Ok(())
    }
}
