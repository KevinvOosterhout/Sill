use super::Workspace;
use eframe::egui;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Upload(bool),
    UploadOpen(bool),
    Download(bool),
    Compare(bool),
    Sync(bool),
    Config,
    Options,
    Automatic,
    Browse,
    Transfers,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        ("Upload to Default Server", Self::Upload(false)),
        ("Upload To…", Self::Upload(true)),
        (
            "Upload All Open Files to Default Server",
            Self::UploadOpen(false),
        ),
        ("Upload All Open Files To…", Self::UploadOpen(true)),
        ("Download from Default Server", Self::Download(false)),
        ("Download From…", Self::Download(true)),
        (
            "Compare Local File with Deployed Version",
            Self::Compare(false),
        ),
        ("Compare with Deployed To…", Self::Compare(true)),
        ("Sync Local Subtree with Deployed", Self::Sync(false)),
        ("Sync with Deployed To…", Self::Sync(true)),
        ("Deployment Configuration…", Self::Config),
        ("Deployment Options…", Self::Options),
        ("Toggle Automatic Upload", Self::Automatic),
        ("Browse Remote Host", Self::Browse),
        ("Show File Transfers", Self::Transfers),
    ];
}

use super::file_menu::settings::{self, Stored};
use crate::{
    editor::read_source_text,
    history::Comparison,
    runner::{Runner, TaskState},
    theme::{self, dialog},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

mod transfer;
mod view;

use transfer::{Prepared, ProcessResult};
use view::Pane;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Target {
    name: String,
    host: String,
    user: String,
    port: u16,
    remote_root: String,
}

impl Target {
    fn new() -> Self {
        Self {
            port: 22,
            remote_root: "/".into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    default: Option<String>,
    targets: Vec<Target>,
    preserve_times: bool,
    timeout_seconds: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default: None,
            targets: Vec::new(),
            preserve_times: false,
            timeout_seconds: 90,
        }
    }
}

impl Settings {
    fn default_target(&self) -> Option<&Target> {
        self.targets
            .iter()
            .find(|target| Some(&target.name) == self.default.as_ref())
    }

    fn validate(&self) -> io::Result<()> {
        if self.targets.len() > 16 {
            return Err(io::Error::other("Configure up to 16 deployment targets."));
        }
        let mut names = BTreeSet::new();
        for target in &self.targets {
            target.validate()?;
            if !names.insert(&target.name) {
                return Err(io::Error::other(
                    "Each deployment target needs a unique name.",
                ));
            }
        }
        if self.default.is_some() && self.default_target().is_none() {
            return Err(io::Error::other(
                "The default deployment target no longer exists.",
            ));
        }
        if !(10..=600).contains(&self.timeout_seconds) {
            return Err(io::Error::other(
                "Choose a timeout between 10 and 600 seconds.",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Upload,
    Download,
    Compare,
    Sync { upload: bool, preview: bool },
    Browse,
}

impl Operation {
    fn title(self) -> &'static str {
        match self {
            Self::Upload => "Upload Files",
            Self::Download => "Download Source File",
            Self::Compare => "Compare with Deployed Version",
            Self::Sync { preview: true, .. } => "Preview Subtree Sync",
            Self::Sync { preview: false, .. } => "Sync Subtree",
            Self::Browse => "Browse Remote Host",
        }
    }
}

#[derive(Clone)]
struct Plan {
    target: Target,
    operation: Operation,
    path: PathBuf,
    files: Vec<PathBuf>,
}

enum Outcome {
    ReadSettings(Stored<Settings>),
    SaveSettings(Stored<Settings>),
    Prepared(Prepared),
    Source(SourceReview),
    Created(PathBuf),
}

struct SourceReview {
    local: PathBuf,
    expected: Option<String>,
    remote: String,
    comparison: Option<Comparison>,
    compare: bool,
}

#[derive(Default)]
pub(super) struct State {
    settings: Option<Stored<Settings>>,
    load_attempted: bool,
    pending: Option<Receiver<io::Result<Outcome>>>,
    writing: bool,
    pane: Option<Pane>,
    runner: Runner,
    process: Option<Prepared>,
    status: Option<String>,
    automatic: Option<Target>,
    queued: BTreeSet<PathBuf>,
}

impl State {
    fn background(
        &mut self,
        ctx: &egui::Context,
        writing: bool,
        action: impl FnOnce() -> io::Result<Outcome> + Send + 'static,
    ) -> io::Result<()> {
        if self.busy() {
            return Err(io::Error::other(
                "Wait for the current deployment operation.",
            ));
        }
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("sill-deployment".into())
            .spawn(move || {
                if sender.send(action()).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })?;
        self.pending = Some(receiver);
        self.writing = writing;
        Ok(())
    }

    fn busy(&self) -> bool {
        self.pending.is_some() || self.process.is_some() || self.runner.is_running()
    }

    fn poll_result(&mut self) -> Option<io::Result<Outcome>> {
        let result = match self.pending.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("The deployment worker stopped."))
            }
            Err(TryRecvError::Empty) => return None,
        };
        self.pending = None;
        self.writing = false;
        Some(result)
    }

    fn request(&mut self, root: &Path, plan: Plan, ctx: &egui::Context) -> io::Result<()> {
        let root = root.to_path_buf();
        let settings = self
            .settings
            .as_ref()
            .ok_or_else(|| io::Error::other("Load the deployment configuration first."))?
            .value
            .clone();
        self.status = Some(format!(
            "Preparing {}…",
            plan.operation.title().to_lowercase()
        ));
        self.background(ctx, false, move || {
            transfer::prepare(&root, plan, &settings).map(Outcome::Prepared)
        })
    }
}

fn settings_path(root: &Path) -> PathBuf {
    root.join(".sill/deployment.json")
}

impl Workspace {
    pub(super) fn deployment_default_name(&self) -> Option<&str> {
        Some(
            self.deployment_menu
                .settings
                .as_ref()?
                .value
                .default_target()?
                .name
                .as_str(),
        )
    }

    pub(super) fn deployment_menu_enabled(&self, action: Action) -> bool {
        self.trust.grants.deployment
            && !self.deployment_menu_open()
            && (matches!(action, Action::Transfers)
                || !self.deployment_menu.busy()
                    && (matches!(action, Action::Config | Action::Options)
                        || self
                            .deployment_menu
                            .settings
                            .as_ref()
                            .is_some_and(|settings| !settings.value.targets.is_empty())))
    }

    pub(super) fn deployment_menu_open(&self) -> bool {
        self.deployment_menu.pane.is_some()
    }

    pub(super) fn deployment_menu_writing(&self) -> bool {
        self.deployment_menu.writing
    }

    pub(super) fn deployment_menu_working(&self) -> bool {
        self.deployment_menu.writing
            || self.deployment_menu.process.is_some()
            || self.deployment_menu.runner.is_running()
    }

    pub(super) fn queue_deployment_uploads(&mut self, paths: Vec<PathBuf>) {
        if self.deployment_menu.automatic.is_none() {
            return;
        }
        for path in paths {
            if self.deployment_menu.queued.len() >= 96 {
                self.deployment_menu.status = Some(
                    "The automatic upload queue is full. Upload any remaining files manually."
                        .into(),
                );
                break;
            }
            if let Ok(path) = path.strip_prefix(&self.project.root)
                && transfer::checked_relative(path, false).is_ok()
            {
                self.deployment_menu.queued.insert(path.to_path_buf());
            }
        }
    }

    pub(super) fn run_deployment_menu(&mut self, action: Action, ctx: &egui::Context) {
        if !self.trust.grants.deployment {
            self.error =
                Some("Deployment is disabled. Change Project Trust and reopen this folder.".into());
            return;
        }
        use Action::*;
        self.deployment_menu.pane = Some(match action {
            Config | Options => Pane::config(action, &self.deployment_menu),
            Automatic => Pane::Automatic,
            Transfers => Pane::Output { browse: false },
            _ => Pane::transfer(action, self),
        });
        ctx.request_repaint();
    }

    pub(super) fn deployment_menu_ui(&mut self, ctx: &egui::Context) {
        if !self.trust.grants.deployment {
            return;
        }
        if !self.deployment_menu.load_attempted {
            self.deployment_menu.load_attempted = true;
            if let Err(error) = self.load_deployment_settings(ctx) {
                self.error = Some(format!("Couldn’t load deployment settings. {error}"));
            }
        }
        if let Some(result) = self.deployment_menu.poll_result()
            && let Err(error) = result.and_then(|outcome| self.deployment_outcome(ctx, outcome))
        {
            self.deployment_menu.status = Some(error.to_string());
            self.error = Some(format!("Deployment failed. {error}"));
        }
        self.poll_deployment_process(ctx);
        self.render_deployment_menu(ctx);
        if !self.deployment_menu.busy()
            && !self.formatting_before_upload()
            && !self.editor.autosaving()
            && !self.deployment_menu.queued.is_empty()
            && let Some(target) = self.deployment_menu.automatic.clone()
        {
            let mut paths = std::mem::take(&mut self.deployment_menu.queued);
            paths.retain(|path| !self.editor.resource_is_dirty(&self.project.root.join(path)));
            if paths.is_empty() {
                return;
            }
            let plan = Plan {
                target,
                operation: Operation::Upload,
                path: PathBuf::new(),
                files: paths.into_iter().collect(),
            };
            if let Err(error) = self.deployment_menu.request(&self.project.root, plan, ctx) {
                self.deployment_menu.status = Some(error.to_string());
            }
        }
    }

    fn load_deployment_settings(&mut self, ctx: &egui::Context) -> io::Result<()> {
        let path = settings_path(&self.project.root);
        self.deployment_menu.background(ctx, false, move || {
            let stored: Stored<Settings> = settings::read(&path)?;
            stored.value.validate()?;
            Ok(Outcome::ReadSettings(stored))
        })
    }

    fn deployment_outcome(&mut self, ctx: &egui::Context, result: Outcome) -> io::Result<()> {
        match result {
            Outcome::ReadSettings(stored) => {
                self.deployment_menu.settings = Some(stored);
                if let Some(Pane::Config { value, .. }) = &mut self.deployment_menu.pane
                    && value.is_none()
                {
                    *value = self
                        .deployment_menu
                        .settings
                        .as_ref()
                        .map(|settings| settings.value.clone());
                }
            }
            Outcome::SaveSettings(stored) => {
                if self
                    .deployment_menu
                    .automatic
                    .as_ref()
                    .is_some_and(|target| Some(target) != stored.value.default_target())
                {
                    self.deployment_menu.automatic = None;
                    self.deployment_menu.queued.clear();
                }
                self.deployment_menu.settings = Some(stored);
                self.deployment_menu.pane = None;
                self.deployment_menu.status = Some("Saved deployment configuration.".into());
                self.editor.focus();
            }
            Outcome::Prepared(prepared) => {
                self.deployment_menu
                    .runner
                    .start(&self.project.root, &prepared.config)?;
                self.deployment_menu.process = Some(prepared);
                ctx.request_repaint_after(Duration::from_millis(45));
            }
            Outcome::Source(review) => self.deployment_menu.pane = Some(Pane::Review(review)),
            Outcome::Created(path) => {
                self.tree.refresh();
                self.tree.reveal(&self.project.root, &path);
                self.editor.open(&path)?;
                self.deployment_menu.pane = None;
                self.editor.focus();
            }
        }
        Ok(())
    }

    fn poll_deployment_process(&mut self, ctx: &egui::Context) {
        let Some(process) = self.deployment_menu.process.as_ref() else {
            return;
        };
        let duration = self
            .deployment_menu
            .settings
            .as_ref()
            .map_or(90, |settings| settings.value.timeout_seconds);
        let runner = &mut self.deployment_menu.runner;
        runner.poll();
        if runner.is_running() {
            if process.exceeded_download_size() {
                self.deployment_menu.status =
                    Some("Download stopped because the source exceeded 2 MiB.".into());
                runner.stop();
            } else if runner
                .elapsed()
                .is_some_and(|elapsed| elapsed >= Duration::from_secs(duration))
            {
                self.deployment_menu.status = Some("The deployment command timed out.".into());
                runner.stop();
            }
            ctx.request_repaint_after(Duration::from_millis(45));
            return;
        }
        let process = self
            .deployment_menu
            .process
            .take()
            .expect("completed transfer");
        if runner.state() != TaskState::Succeeded {
            if self
                .deployment_menu
                .status
                .as_deref()
                .is_none_or(|status| status.starts_with("Preparing "))
            {
                self.deployment_menu.status = Some(runner.status().to_owned());
            }
            return;
        }
        self.deployment_menu.status = Some(runner.status().to_owned());
        match process.result {
            ProcessResult::Transfer | ProcessResult::Browse => (),
            ProcessResult::SyncPreview(plan) => {
                self.deployment_menu.pane = Some(Pane::SyncReview(plan));
            }
            ProcessResult::Download {
                local,
                staged,
                expected,
                compare,
            } => {
                let result = self.deployment_menu.background(ctx, false, move || {
                    let remote = read_source_text(staged.as_ref())?;
                    let comparison = expected.as_ref().map(|text| {
                        Comparison::new(
                            "Deployed version",
                            remote.clone(),
                            local.clone(),
                            text.clone(),
                        )
                    });
                    Ok(Outcome::Source(SourceReview {
                        local,
                        expected,
                        remote,
                        comparison,
                        compare,
                    }))
                });
                if let Err(error) = result {
                    self.deployment_menu.status = Some(error.to_string());
                }
            }
        }
    }
}
