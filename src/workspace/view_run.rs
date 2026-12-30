use super::{Dock, Workspace};
use eframe::egui;
use std::path::Path;

mod bidi;
mod figma;
mod live;
mod targets;
mod valgrind;

pub(super) use bidi::Direction;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Bidi(Direction),
    FigmaLayers,
    FigmaInspect,
    NotebookVariables,
    NotebookPlots,
    NotebookData,
    Targets,
    Valgrind,
    LiveEdit,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        (
            "Bidi Base Direction: Content-Based",
            Self::Bidi(Direction::Content),
        ),
        (
            "Bidi Base Direction: Left-to-Right",
            Self::Bidi(Direction::Ltr),
        ),
        (
            "Bidi Base Direction: Right-to-Left",
            Self::Bidi(Direction::Rtl),
        ),
        ("Figma Layers", Self::FigmaLayers),
        ("Figma Inspect", Self::FigmaInspect),
        ("Jupyter Variables", Self::NotebookVariables),
        ("Plots", Self::NotebookPlots),
        ("Data View", Self::NotebookData),
        ("Manage Run Targets…", Self::Targets),
        ("Run with Valgrind Memcheck", Self::Valgrind),
        ("Update Application", Self::LiveEdit),
    ];
}

#[derive(Clone, Copy)]
enum Inspector {
    Bidi,
    Figma(bool),
    Notebook(super::dev_tools::NotebookInspector),
}

pub(super) struct State {
    inspector: Option<Inspector>,
    bidi: bidi::View,
    figma: figma::View,
    targets: targets::State,
    valgrind: valgrind::State,
    live: live::State,
}

impl State {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            inspector: None,
            bidi: bidi::View::default(),
            figma: figma::View::default(),
            targets: targets::State::new(root),
            valgrind: valgrind::State::default(),
            live: live::State::default(),
        }
    }

    pub(super) fn hide_inspector(&mut self) {
        self.inspector = None;
    }

    pub(super) fn inspector_title(&self) -> Option<&'static str> {
        self.inspector.map(|panel| match panel {
            Inspector::Bidi => "Bidirectional Text",
            Inspector::Figma(false) => "Figma Layers",
            Inspector::Figma(true) => "Figma Inspect",
            Inspector::Notebook(kind) => kind.title(),
        })
    }
}

impl Workspace {
    pub(super) fn view_run_enabled(&self, action: Action) -> bool {
        match action {
            Action::Bidi(_) => self.editor.active_document().is_some(),
            Action::Valgrind => self
                .project
                .configs
                .get(self.selected_config)
                .is_some_and(|config| config.kind == crate::runner::RunKind::Run),
            Action::LiveEdit => self.debugger.browser_debug_endpoint().is_some(),
            _ => true,
        }
    }

    pub(super) fn run_view_run(&mut self, action: Action, ctx: &egui::Context) {
        use super::dev_tools::NotebookInspector as Note;
        let inspector = match action {
            Action::Bidi(direction) => {
                self.view_run.bidi.set(direction);
                Some(Inspector::Bidi)
            }
            Action::FigmaLayers | Action::FigmaInspect => {
                let link = self.figma_design_link().to_owned();
                self.view_run.figma.seed(&link);
                Some(Inspector::Figma(matches!(action, Action::FigmaInspect)))
            }
            Action::NotebookVariables => Some(Inspector::Notebook(Note::Variables)),
            Action::NotebookPlots => Some(Inspector::Notebook(Note::Plots)),
            Action::NotebookData => Some(Inspector::Notebook(Note::Data)),
            Action::Targets => {
                self.view_run.targets.open();
                None
            }
            Action::Valgrind => {
                if let Some(config) = self.project.configs.get(self.selected_config) {
                    self.view_run.valgrind.open(config.clone());
                }
                None
            }
            Action::LiveEdit => {
                if let Some(endpoint) = self.debugger.browser_debug_endpoint() {
                    self.view_run.live.open(endpoint, ctx);
                }
                None
            }
        };
        if let Some(inspector) = inspector {
            if matches!(inspector, Inspector::Notebook(_)) {
                self.prepare_notebook_inspector();
            }
            self.view_run.inspector = Some(inspector);
            self.show_dock(Dock::ViewTools);
        }
        ctx.request_repaint();
    }

    pub(super) fn configured_run_target(
        &mut self,
        config: &crate::runner::RunConfig,
    ) -> Result<Option<targets::Invocation>, String> {
        self.view_run.targets.for_run(config)
    }

    pub(super) fn view_run_open(&self) -> bool {
        self.view_run.targets.is_open()
            || self.view_run.valgrind.is_open()
            || self.view_run.live.is_open()
    }

    pub(super) fn view_run_committing(&self) -> bool {
        self.view_run.targets.committing()
    }

    pub(super) fn view_run_ui(&mut self, ctx: &egui::Context) {
        let had_modal = self.view_run_open();
        self.view_run.targets.ui(ctx);
        self.view_run.live.ui(
            ctx,
            self.debugger.browser_debug_endpoint(),
            self.editor.has_dirty(),
        );
        self.view_run
            .valgrind
            .ui(ctx, &self.project.root, self.editor.has_dirty());
        if let Some(report) = self.view_run.valgrind.take_results() {
            self.show_valgrind_results(report);
        }
        if had_modal && !self.view_run_open() {
            self.editor.focus();
        }
    }

    pub(super) fn view_run_inspector(&mut self, ui: &mut egui::Ui) {
        match self.view_run.inspector {
            Some(Inspector::Bidi) => self.view_run.bidi.ui(ui, self.editor.active_document()),
            Some(Inspector::Figma(inspect)) => self.view_run.figma.ui(ui, inspect),
            Some(Inspector::Notebook(kind)) => self.notebook_inspector_ui(ui, kind),
            None => (),
        }
    }
}
