use super::{
    GitPanel,
    repository::{self, ChangeKind, Mutation, Repository, Result, command, display_text},
    workflows::{Cancellation, execute, execute_with_output_limit},
};
use crate::{
    icons::{self, Icon},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

mod diagram;

const MAX_PATCH_BYTES: usize = 8 * 1024 * 1024;
const MAX_FILES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    CreatePatch,
    ApplyPatch,
    ApplyClipboardPatch,
    Shelve,
    ShowShelf,
    Rollback,
    ChangesDiagram,
}

pub(super) struct Dialog {
    body: Body,
}

enum Body {
    Files(Files),
    Patch(Patch),
    Diagram(Load<diagram::Diagram>),
}

#[derive(Clone, Debug)]
struct Origin {
    root: PathBuf,
    head: Option<String>,
}

impl Origin {
    fn new(repo: &Repository) -> Self {
        Self {
            root: repo.root.clone(),
            head: repo.head.clone(),
        }
    }

    fn validate(&self, project: &Path) -> Result<Repository> {
        let repo = repository::snapshot(project)?.ok_or("The Git repository is unavailable.")?;
        if repo.root != self.root || repo.head != self.head || repo.operation.is_some() {
            return Err(
                "The repository changed. Close this dialog and reopen the Git action.".into(),
            );
        }
        Ok(repo)
    }
}

#[derive(Debug)]
pub(super) struct Job {
    origin: Origin,
    task: Task,
}

#[derive(Debug)]
enum Task {
    Export {
        paths: Vec<PathBuf>,
        to: PathBuf,
    },
    Apply(Vec<u8>),
    Shelve {
        paths: Vec<PathBuf>,
        name: String,
    },
    Rollback {
        paths: Vec<PathBuf>,
        reviewed: Review,
    },
}

impl Job {
    pub(super) fn changes_worktree(&self) -> bool {
        !matches!(self.task, Task::Export { .. })
    }

    pub(super) fn apply(
        self,
        project: &Path,
        root: Option<&Path>,
        cancel: &Cancellation,
    ) -> Result<String> {
        if root != Some(self.origin.root.as_path()) {
            return Err("The Git repository changed. Reopen the Git action.".into());
        }
        let repo = self.origin.validate(project)?;
        match self.task {
            Task::Export { paths, to } => {
                validate_paths(&repo, &paths, FileAction::Export)?;
                export_patch(&repo, &paths, &to, cancel)
            }
            Task::Apply(bytes) => with_patch(&bytes, |patch| {
                git_apply(&repo.root, patch, &["--check"], cancel)?;
                git_apply(&repo.root, patch, &[], cancel)?;
                Ok("Applied patch to the working tree.".into())
            }),
            Task::Shelve { paths, name } => {
                validate_paths(&repo, &paths, FileAction::Shelve)?;
                let staged = staged_diff(&repo.root, &paths, cancel)?;
                stash_selected(&repo, &paths, &staged, &name, true, cancel)?;
                Ok("Shelved the selected changes. Review them in Git Stashes.".into())
            }
            Task::Rollback { paths, reviewed } => {
                validate_paths(&repo, &paths, FileAction::Rollback)?;
                let [staged, worktree] = fingerprints(&repo.root, &paths, cancel)?;
                if [staged.as_slice(), worktree.as_slice()]
                    != reviewed.diffs.each_ref().map(Vec::as_slice)
                {
                    return Err("The selected changes changed since review. Open Rollback again to review the current changes.".into());
                }
                stash_selected(
                    &repo,
                    &paths,
                    &staged,
                    "Sill rollback backup",
                    false,
                    cancel,
                )?;
                Ok("Rolled back selected changes. Restore them from “Sill rollback backup” in Git Stashes.".into())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileAction {
    Export,
    Shelve,
    Rollback,
}

impl FileAction {
    fn title(self) -> &'static str {
        match self {
            Self::Export => "Create Patch from Local Changes",
            Self::Shelve => "Shelve Changes",
            Self::Rollback => "Rollback Changes",
        }
    }
}

impl GitPanel {
    pub(crate) fn changes_enabled(&self, action: Action, dirty: bool) -> bool {
        let Some(repo) = self.repository() else {
            return false;
        };
        if action == Action::ShowShelf {
            return true;
        }
        if self.mutating || self.action.is_some() || self.confirmation.is_some() {
            return false;
        }
        match action {
            Action::ChangesDiagram => !repo.entries.is_empty(),
            Action::CreatePatch => {
                !dirty && repo.operation.is_none() && has_candidates(repo, FileAction::Export)
            }
            Action::ApplyPatch | Action::ApplyClipboardPatch => !dirty && repo.operation.is_none(),
            Action::Shelve => {
                !dirty
                    && repo.head.is_some()
                    && repo.operation.is_none()
                    && has_candidates(repo, FileAction::Shelve)
            }
            Action::Rollback => {
                !dirty
                    && repo.head.is_some()
                    && repo.operation.is_none()
                    && has_candidates(repo, FileAction::Rollback)
            }
            Action::ShowShelf => unreachable!(),
        }
    }

    pub(super) fn open_file_rollback(&mut self, path: &Path, dirty: bool, ctx: &egui::Context) {
        if !self.changes_enabled(Action::Rollback, dirty) {
            return;
        }
        let Some(repo) = self.repository() else {
            return;
        };
        let mut files = Files::for_paths(
            repo,
            FileAction::Rollback,
            candidates(repo, FileAction::Rollback)
                .find(|candidate| *candidate == path)
                .map(Path::to_path_buf)
                .into_iter()
                .collect(),
        );
        if let Some((_, selected)) = files.files.first_mut() {
            *selected = true;
            files.selected = 1;
            files.start_review(ctx);
            self.changes_menu = Some(Dialog {
                body: Body::Files(files),
            });
            ctx.request_repaint();
        }
    }

    pub(crate) fn open_changes_menu(&mut self, action: Action, ctx: &egui::Context) {
        if !self.changes_enabled(action, false) {
            return;
        }
        let Some(repo) = self.repository() else {
            return;
        };
        let body = match action {
            Action::ShowShelf => {
                self.show_stashes();
                self.changes_menu = None;
                return;
            }
            Action::CreatePatch => Body::Files(Files::new(repo, FileAction::Export)),
            Action::Shelve => Body::Files(Files::new(repo, FileAction::Shelve)),
            Action::Rollback => Body::Files(Files::new(repo, FileAction::Rollback)),
            Action::ApplyPatch => Body::Patch(Patch::new(repo, PatchSource::File(String::new()))),
            Action::ApplyClipboardPatch => {
                Body::Patch(Patch::new(repo, PatchSource::Clipboard(None)))
            }
            Action::ChangesDiagram => {
                let paths = repo
                    .entries
                    .iter()
                    .map(|entry| entry.path.clone())
                    .collect();
                let root = repo.root.clone();
                let head = repo.head.clone();
                Body::Diagram(Load::start(ctx, move |cancel| {
                    diagram::load(&root, head.as_deref(), paths, cancel)
                }))
            }
        };
        self.changes_menu = Some(Dialog { body });
        ctx.request_repaint();
    }

    pub(crate) fn show_changes_menu(&mut self, ctx: &egui::Context, dirty: bool) {
        let Some(mut dialog) = self.changes_menu.take() else {
            return;
        };
        let idle = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let reply = match &mut dialog.body {
            Body::Files(files) => files.show(ctx, idle && !dirty),
            Body::Patch(patch) => patch.show(ctx, idle && !dirty),
            Body::Diagram(diagram) => {
                diagram.poll(ctx);
                let response = dialog::show(
                    ctx,
                    egui::Id::new("git-local-changes-diagram"),
                    700.0,
                    |ui| {
                        let close = dialog::header(ui, "Local Changes Diagram");
                        show_load(ui, diagram, diagram::show);
                        close
                    },
                );
                Reply::close_if(response.inner || response.should_close())
            }
        };
        match reply {
            Reply::Submit(job) => {
                self.feedback = None;
                self.action = Some(Mutation::MenuChanges(job));
                ctx.request_repaint();
            }
            Reply::Keep => self.changes_menu = Some(dialog),
            Reply::Close => (),
        }
    }
}

enum Reply {
    Keep,
    Close,
    Submit(Job),
}

impl Reply {
    fn close_if(close: bool) -> Self {
        if close { Self::Close } else { Self::Keep }
    }
}

fn candidates(repo: &Repository, action: FileAction) -> impl Iterator<Item = &Path> {
    repo.entries
        .iter()
        .filter(move |entry| {
            !entry.includes(ChangeKind::Conflict)
                && (entry.includes(ChangeKind::Staged) || entry.includes(ChangeKind::Working))
                && (action != FileAction::Rollback || entry.status(ChangeKind::Working) != b'?')
                && valid_path(&entry.path)
        })
        .map(|entry| entry.path.as_path())
}

fn has_candidates(repo: &Repository, action: FileAction) -> bool {
    candidates(repo, action).next().is_some()
}

fn validate_paths(repo: &Repository, paths: &[PathBuf], action: FileAction) -> Result<()> {
    let allowed: std::collections::HashSet<_> = candidates(repo, action).collect();
    if paths.is_empty()
        || paths.len() > MAX_FILES
        || paths.iter().any(|path| !allowed.contains(path.as_path()))
    {
        return Err("The selected changes are no longer available. Reopen the Git action to review the current files.".into());
    }
    Ok(())
}

fn valid_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|part| {
            matches!(
                part,
                Component::Normal(name) if !name.eq_ignore_ascii_case(".git")
            )
        })
}

struct Files {
    action: FileAction,
    origin: Origin,
    files: Vec<(PathBuf, bool)>,
    selected: usize,
    value: String,
    review: Option<Load<Review>>,
}

impl Files {
    fn new(repo: &Repository, action: FileAction) -> Self {
        let mut paths: Vec<_> = candidates(repo, action).map(Path::to_path_buf).collect();
        paths.sort_unstable();
        paths.dedup();
        Self::for_paths(repo, action, paths)
    }

    fn for_paths(repo: &Repository, action: FileAction, paths: Vec<PathBuf>) -> Self {
        let select = action != FileAction::Rollback && paths.len() <= MAX_FILES;
        let selected = if select { paths.len() } else { 0 };
        Self {
            origin: Origin::new(repo),
            action,
            files: paths.into_iter().map(|path| (path, select)).collect(),
            selected,
            value: if action == FileAction::Export {
                "changes.patch".into()
            } else {
                String::new()
            },
            review: None,
        }
    }

    fn start_review(&mut self, ctx: &egui::Context) {
        let paths = self.selected_paths();
        let root = self.origin.root.clone();
        self.review = Some(Load::start(ctx, move |cancel| {
            Review::load(&root, &paths, cancel)
        }));
    }

    fn show(&mut self, ctx: &egui::Context, available: bool) -> Reply {
        if let Some(review) = &mut self.review {
            review.poll(ctx);
        }
        let mut confirm = false;
        let mut inspect = false;
        let mut back = false;
        let response = dialog::show(ctx, egui::Id::new("git-change-files"), 600.0, |ui| {
            let close = dialog::header(ui, self.action.title());
            if let Some(review) = &self.review {
                ui.label("The selected changes will be removed from the working tree and index. Restore them from Git Stashes using “Sill rollback backup”.");
                egui::ScrollArea::vertical()
                    .max_height(dialog::remaining_height(ui, 60.0).clamp(56.0, 300.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        show_load(ui, review, |ui, review| {
                            ui.monospace(&review.summary);
                        });
                    });
                dialog::footer(ui, |ui| {
                    confirm = icons::primary_action(
                        ui,
                        available && review.ready(),
                        Icon::Undo,
                        "Roll Back and Save Backup",
                    )
                    .clicked();
                    back = ui.add(icons::action_button(Icon::Back, "Back")).clicked();
                });
            } else {
                if self.action != FileAction::Rollback {
                    ui.label(match self.action {
                        FileAction::Export => "Patch path (absolute or relative to the repository)",
                        FileAction::Shelve => "Shelf name",
                        FileAction::Rollback => unreachable!(),
                    });
                    ui.add(
                        theme::text_field(&mut self.value)
                            .desired_width(ui.available_width())
                            .char_limit(4096),
                    );
                }
                self.selection(ui);
                if !available {
                    ui.weak("Save editor changes and wait for Git to finish before proceeding.");
                }
                dialog::footer(ui, |ui| {
                    let has_files = self.selected > 0;
                    match self.action {
                        FileAction::Rollback => {
                            inspect = icons::primary_action(
                                ui,
                                available && has_files,
                                Icon::Diff,
                                "Review Rollback",
                            )
                            .clicked();
                        }
                        FileAction::Export | FileAction::Shelve => {
                            let label = if self.action == FileAction::Export {
                                "Save Patch"
                            } else {
                                "Shelve"
                            };
                            confirm = icons::primary_action(
                                ui,
                                available && has_files && !self.value.trim().is_empty(),
                                Icon::Save,
                                label,
                            )
                            .clicked();
                        }
                    }
                });
            }
            close
        });
        if response.inner || response.should_close() {
            return Reply::Close;
        }
        if back {
            self.review = None;
        }
        if inspect {
            self.start_review(ctx);
        }
        if !confirm {
            return Reply::Keep;
        }
        let paths = self.selected_paths();
        let task = match self.action {
            FileAction::Export => Task::Export {
                paths,
                to: self.origin.root.join(self.value.trim()),
            },
            FileAction::Shelve => Task::Shelve {
                paths,
                name: format!("Sill shelf: {}", self.value.trim()),
            },
            FileAction::Rollback => {
                let Some(Load::Done(Ok(reviewed))) = self.review.take() else {
                    return Reply::Keep;
                };
                Task::Rollback { paths, reviewed }
            }
        };
        Reply::Submit(Job {
            origin: self.origin.clone(),
            task,
        })
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.files
            .iter()
            .filter(|(_, included)| *included)
            .map(|(path, _)| path.clone())
            .collect()
    }

    fn selection(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(format!(
                "{} of {} files selected",
                self.selected,
                self.files.len()
            ));
            if ui
                .add_enabled(
                    self.files.len() <= MAX_FILES,
                    icons::button(Icon::Select, "Select All")
                        .style(|button| button.frame_when_inactive(false)),
                )
                .clicked()
            {
                self.files
                    .iter_mut()
                    .for_each(|(_, checked)| *checked = true);
                self.selected = self.files.len();
            }
            if ui
                .add_enabled(
                    self.selected != 0,
                    icons::button(Icon::Close, "Clear")
                        .style(|button| button.frame_when_inactive(false)),
                )
                .clicked()
            {
                self.files
                    .iter_mut()
                    .for_each(|(_, checked)| *checked = false);
                self.selected = 0;
            }
            if self.files.len() > MAX_FILES {
                ui.weak(format!("Select up to {MAX_FILES} files per operation."));
            }
        });
        egui::ScrollArea::vertical()
            .max_height(dialog::remaining_height(ui, 88.0).clamp(72.0, 255.0))
            .show_rows(ui, theme::CONTROL_HEIGHT, self.files.len(), |ui, rows| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for (path, checked) in &mut self.files[rows] {
                    if ui
                        .add_enabled(
                            *checked || self.selected < MAX_FILES,
                            egui::Checkbox::new(checked, path.to_string_lossy()),
                        )
                        .on_hover_text(path.display().to_string())
                        .changed()
                    {
                        if *checked {
                            self.selected += 1;
                        } else {
                            self.selected -= 1;
                        }
                    }
                }
            });
    }
}

struct Patch {
    origin: Origin,
    source: PatchSource,
    preview: Option<Load<(Vec<u8>, String)>>,
    #[cfg(target_os = "macos")]
    picker: Option<Receiver<Option<PathBuf>>>,
    #[cfg(target_os = "macos")]
    picked_path: Option<PathBuf>,
    focus: bool,
}

enum PatchSource {
    File(String),
    Clipboard(Option<Vec<u8>>),
}

impl Patch {
    fn new(repo: &Repository, source: PatchSource) -> Self {
        Self {
            origin: Origin::new(repo),
            source,
            preview: None,
            #[cfg(target_os = "macos")]
            picker: None,
            #[cfg(target_os = "macos")]
            picked_path: None,
            focus: true,
        }
    }

    fn show(&mut self, ctx: &egui::Context, available: bool) -> Reply {
        #[cfg(target_os = "macos")]
        if let Some(picker) = &self.picker {
            match picker.try_recv() {
                Ok(path) => {
                    self.picker = None;
                    if let Some(path) = path {
                        self.source = PatchSource::File(path.display().to_string());
                        self.picked_path = Some(path);
                    }
                }
                Err(TryRecvError::Disconnected) => self.picker = None,
                Err(TryRecvError::Empty) => (),
            }
        }
        if let Some(preview) = &mut self.preview {
            preview.poll(ctx);
        }
        let title = match self.source {
            PatchSource::File(_) => "Apply Patch",
            PatchSource::Clipboard(_) => "Apply Patch from Clipboard",
        };
        let mut inspect = false;
        let mut apply = false;
        let mut back = false;
        let response = dialog::show(ctx, egui::Id::new("git-apply-patch"), 600.0, |ui| {
            let close = dialog::header(ui, title);
            if let Some(preview) = &self.preview {
                show_load(ui, preview, |ui, (_, summary)| {
                    ui.label("The patch has been checked against the working tree. Review the files before applying it.");
                    egui::ScrollArea::vertical()
                        .max_height(dialog::remaining_height(ui, 82.0).max(56.0))
                        .show(ui, |ui| ui.monospace(summary));
                });
                dialog::footer(ui, |ui| {
                    apply = icons::primary_action(
                        ui,
                        available && preview.ready(),
                        Icon::Paste,
                        "Apply",
                    )
                    .clicked();
                    back = ui.add(icons::action_button(Icon::Back, "Back")).clicked();
                });
            } else {
                let ready = self.source_ui(ui);
                dialog::footer(ui, |ui| {
                    inspect =
                        icons::primary_action(ui, available && ready, Icon::Diff, "Review Patch")
                            .clicked();
                });
            }
            if !available {
                ui.weak("Save editor changes and wait for Git to finish before proceeding.");
            }
            close
        });
        if response.inner || response.should_close() {
            return Reply::Close;
        }
        if back {
            self.preview = None;
            self.focus = true;
        }
        if inspect {
            let root = self.origin.root.clone();
            let input = match &self.source {
                PatchSource::File(path) => {
                    #[cfg(target_os = "macos")]
                    let input = self
                        .picked_path
                        .clone()
                        .unwrap_or_else(|| root.join(path.trim()));
                    #[cfg(not(target_os = "macos"))]
                    let input = root.join(path.trim());
                    PatchInput::File(input)
                }
                PatchSource::Clipboard(Some(bytes)) => PatchInput::Bytes(bytes.clone()),
                PatchSource::Clipboard(None) => return Reply::Keep,
            };
            self.preview = Some(Load::start(ctx, move |cancel| input.preview(&root, cancel)));
        }
        if apply && let Some(Load::Done(Ok((bytes, _)))) = self.preview.take() {
            return Reply::Submit(Job {
                origin: self.origin.clone(),
                task: Task::Apply(bytes),
            });
        }
        Reply::Keep
    }

    fn source_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let field = match &mut self.source {
            PatchSource::File(path) => {
                ui.label("Enter a patch file path. Relative paths start at the repository root.");
                let field = ui
                    .horizontal(|ui| {
                        let field = ui.add(
                            theme::text_field(path)
                                .hint_text("changes.patch")
                                .desired_width(450.0),
                        );
                        #[cfg(target_os = "macos")]
                        {
                            if field.changed() {
                                self.picked_path = None;
                            }
                            if ui
                                .add_enabled(
                                    self.picker.is_none(),
                                    icons::action_button(Icon::Project, "Browse…"),
                                )
                                .clicked()
                            {
                                self.picker = crate::app::pick_path(ui.ctx(), false);
                            }
                        }
                        field
                    })
                    .inner;
                (field, !path.trim().is_empty())
            }
            PatchSource::Clipboard(bytes) => {
                let pasted = ui.input_mut(|input| {
                    let mut pasted = None;
                    input.events.retain_mut(|event| {
                        if let egui::Event::Paste(text) = event {
                            pasted = Some(if text.is_empty() || text.len() > MAX_PATCH_BYTES {
                                Err("Copy a nonempty patch up to 8 MiB.")
                            } else {
                                Ok(std::mem::take(text).into_bytes())
                            });
                            false
                        } else {
                            true
                        }
                    });
                    pasted
                });
                if let Some(result) = pasted {
                    match result {
                        Ok(received) => {
                            *bytes = Some(received);
                        }
                        Err(error) => {
                            *bytes = None;
                            super::toast::report(ui.ctx(), error);
                        }
                    }
                }
                ui.label(
                    "Use Paste or read the current clipboard, then review the affected files.",
                );
                let button = ui.add(icons::action_button(Icon::Paste, "Read Clipboard"));
                if button.clicked() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                }
                if let Some(bytes) = &bytes {
                    ui.label(format!("{} bytes loaded from the clipboard", bytes.len()));
                }
                (button, bytes.is_some())
            }
        };
        if std::mem::take(&mut self.focus) {
            field.0.request_focus();
        }
        field.1
    }
}

enum PatchInput {
    File(PathBuf),
    Bytes(Vec<u8>),
}

impl PatchInput {
    fn preview(self, root: &Path, cancel: &Cancellation) -> Result<(Vec<u8>, String)> {
        let bytes = match self {
            Self::File(path) => read_patch(&path)?,
            Self::Bytes(bytes) => bytes,
        };
        let summary = with_patch(&bytes, |patch| {
            git_apply(root, patch, &["--check"], cancel)?;
            let info = git_apply(root, patch, &["--stat", "--summary"], cancel)?;
            Ok(display_text(&info))
        })?;
        Ok((bytes, summary))
    }
}

fn read_patch(path: &Path) -> Result<Vec<u8>> {
    if !fs::metadata(path)
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Choose a regular patch file.".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take((MAX_PATCH_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_PATCH_BYTES {
        return Err("Choose a patch file up to 8 MiB.".into());
    }
    Ok(bytes)
}

fn with_patch<T>(bytes: &[u8], run: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    if bytes.is_empty() || bytes.len() > MAX_PATCH_BYTES {
        return Err("Choose a nonempty patch up to 8 MiB.".into());
    }
    let mut file = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    run(file.path())
}

fn git_apply(
    root: &Path,
    patch: &Path,
    options: &[&str],
    cancel: &Cancellation,
) -> Result<Vec<u8>> {
    let mut git = command(root);
    git.args(["apply", "--whitespace=nowarn"])
        .args(options)
        .arg("--")
        .arg(patch);
    execute(git, cancel)
}

fn diff_command(root: &Path) -> std::process::Command {
    let mut git = command(root);
    git.arg("--literal-pathspecs").args([
        "diff",
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-color",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--ignore-submodules=none",
    ]);
    git
}

fn bounded_diff(
    mut git: std::process::Command,
    paths: &[PathBuf],
    cancel: &Cancellation,
) -> Result<Vec<u8>> {
    git.arg("--").args(paths);
    execute_with_output_limit(git, cancel, MAX_PATCH_BYTES).map_err(|error| {
        format!("{error} Select smaller groups of files if the patch is too large.")
    })
}

fn export_patch(
    repo: &Repository,
    paths: &[PathBuf],
    to: &Path,
    cancel: &Cancellation,
) -> Result<String> {
    let directory = temporary_index(repo, cancel)?;
    let index = directory.path().join("index");

    let mut add = command(&repo.root);
    add.env("GIT_INDEX_FILE", &index)
        .args(["--literal-pathspecs", "add", "-A", "--"])
        .args(paths);
    execute(add, cancel)?;

    let mut diff = diff_command(&repo.root);
    diff.env("GIT_INDEX_FILE", index).arg("--cached");
    if let Some(head) = &repo.head {
        diff.arg(head);
    }
    let bytes = bounded_diff(diff, paths, cancel)?;
    if bytes.is_empty() {
        return Err("The selected files have no net changes against HEAD.".into());
    }
    if cancel.cancelled() {
        return Err("Patch creation was cancelled.".into());
    }
    let parent = to.parent().ok_or("Choose a file path for the patch.")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    file.write_all(&bytes).map_err(|error| error.to_string())?;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    file.persist_noclobber(to).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            "A file already exists at that path. Choose a new patch filename.".into()
        } else {
            error.to_string()
        }
    })?;
    Ok(format!("Saved patch to {}.", to.display()))
}

fn temporary_index(repo: &Repository, cancel: &Cancellation) -> Result<tempfile::TempDir> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut git = command(&repo.root);
    git.env("GIT_INDEX_FILE", directory.path().join("index"))
        .args(["read-tree", repo.head.as_deref().unwrap_or("--empty")]);
    execute(git, cancel)?;
    Ok(directory)
}

fn staged_diff(root: &Path, paths: &[PathBuf], cancel: &Cancellation) -> Result<Vec<u8>> {
    let mut git = diff_command(root);
    git.arg("--cached");
    bounded_diff(git, paths, cancel)
}

fn stash_selected(
    repo: &Repository,
    paths: &[PathBuf],
    staged: &[u8],
    message: &str,
    include_untracked: bool,
    cancel: &Cancellation,
) -> Result<()> {
    let head = repo
        .head
        .as_deref()
        .ok_or("Create an initial commit first.")?;
    // A scoped stash still records the entire index. An alternate index keeps
    // unrelated staged changes out of both the shelf and the rollback backup.
    let directory = temporary_index(repo, cancel)?;
    let index = directory.path().join("index");
    if !staged.is_empty() {
        with_patch(staged, |patch| {
            let mut git = command(&repo.root);
            git.env("GIT_INDEX_FILE", &index)
                .args(["apply", "--cached", "--whitespace=nowarn", "--"])
                .arg(patch);
            execute(git, cancel)?;
            Ok(())
        })?;
    }

    let previous_stash = repository::revision(&repo.root, "refs/stash");
    let mut git = command(&repo.root);
    git.env("GIT_INDEX_FILE", &index)
        .args(["--literal-pathspecs", "stash", "push"])
        .args(include_untracked.then_some("--include-untracked"))
        .args(["--message", message, "--"])
        .args(paths);
    execute(git, cancel).map_err(|error| {
        format!("{error} Check Git Stashes and the working tree before retrying.")
    })?;
    let backup = repository::revision(&repo.root, "refs/stash");
    if backup.is_none() || backup == previous_stash {
        return Err("Git did not create a stash for the selected changes. Review the current repository and retry.".into());
    }
    if staged.is_empty() {
        return Ok(());
    }

    let selected: std::collections::HashSet<_> = paths.iter().map(PathBuf::as_path).collect();
    let staged_paths = repo
        .entries
        .iter()
        .filter(|entry| {
            entry.includes(ChangeKind::Staged) && selected.contains(entry.path.as_path())
        })
        .map(|entry| &entry.path);
    let restore_index = || -> Result<()> {
        if repository::revision(&repo.root, "HEAD").as_deref() != Some(head)
            || staged_diff(&repo.root, paths, cancel)? != staged
        {
            return Err("HEAD or the selected index entries changed.".into());
        }
        let mut git = command(&repo.root);
        git.args([
            "--literal-pathspecs",
            "restore",
            "--source",
            head,
            "--staged",
            "--",
        ])
        .args(staged_paths);
        execute(git, cancel)?;
        Ok(())
    };
    restore_index().map_err(|error| {
        format!("{error} The selected changes are saved in Git Stashes as “{message}”. Review the remaining staged changes before retrying.")
    })
}

#[derive(Debug)]
struct Review {
    diffs: [Vec<u8>; 2],
    summary: String,
}

impl Review {
    fn load(root: &Path, paths: &[PathBuf], cancel: &Cancellation) -> Result<Self> {
        let diffs = fingerprints(root, paths, cancel)?;
        let summary = ["Staged changes", "Working-tree changes"]
            .into_iter()
            .zip([true, false])
            .map(|(label, staged)| {
                let mut git = diff_command(root);
                git.args(staged.then_some("--cached"))
                    .args(["--stat", "--stat-count=10", "--stat-width=75", "--"])
                    .args(paths);
                let stat = execute(git, cancel)?;
                Ok(format!("{label}\n{}", display_text(&stat).trim_end()))
            })
            .collect::<Result<Vec<_>>>()?
            .join("\n\n");
        Ok(Self { diffs, summary })
    }
}

fn fingerprints(root: &Path, paths: &[PathBuf], cancel: &Cancellation) -> Result<[Vec<u8>; 2]> {
    let index = staged_diff(root, paths, cancel)?;
    let worktree = bounded_diff(diff_command(root), paths, cancel)?;
    Ok([index, worktree])
}

enum Load<T> {
    Pending(Background<T>),
    Done(Result<T>),
}

struct Background<T> {
    receiver: Receiver<Result<T>>,
    cancel: Cancellation,
}

impl<T> Drop for Background<T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl<T: Send + 'static> Load<T> {
    fn start(
        ctx: &egui::Context,
        run: impl FnOnce(&Cancellation) -> Result<T> + Send + 'static,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let viewport = ctx.viewport_id();
        let worker_ctx = ctx.clone();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let worker = std::thread::Builder::new()
            .name("sill-git-changes-preview".into())
            .spawn(move || {
                if sender.send(run(&worker_cancel)).is_ok() {
                    worker_ctx.request_repaint_of(viewport);
                }
            });
        match worker {
            Ok(_) => Self::Pending(Background { receiver, cancel }),
            Err(error) => {
                let error = format!("Couldn’t start Git preview: {error}");
                super::toast::report(ctx, error.clone());
                Self::Done(Err(error))
            }
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Self::Pending(worker) = self {
            let result = match worker.receiver.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => {
                    Err("The Git preview stopped. Go back and retry.".into())
                }
                Err(TryRecvError::Empty) => return,
            };
            if let Err(error) = &result {
                super::toast::report(ctx, error.clone());
            }
            *self = Self::Done(result);
        }
    }

    fn ready(&self) -> bool {
        matches!(self, Self::Done(Ok(_)))
    }
}

fn show_load<T>(ui: &mut egui::Ui, load: &Load<T>, show: impl FnOnce(&mut egui::Ui, &T)) {
    match load {
        Load::Pending(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparing Git preview…");
            });
        }
        Load::Done(Ok(result)) => show(ui, result),
        Load::Done(Err(_)) => {
            ui.weak("Git preview unavailable.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run(root: &Path, args: &[&str]) -> Vec<u8> {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .expect("Git is installed");
        assert!(
            output.status.success(),
            "{args:?} failed: {}",
            display_text(&output.stderr)
        );
        output.stdout
    }

    fn repository() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        run(root, &["init", "--quiet"]);
        run(root, &["config", "user.name", "Sill Test"]);
        run(root, &["config", "user.email", "test@example.com"]);
        run(root, &["config", "commit.gpgsign", "false"]);
        run(root, &["config", "core.autocrlf", "false"]);
        fs::write(root.join("source.txt"), "before\n").unwrap();
        fs::write(root.join("separate.txt"), "untouched\n").unwrap();
        run(root, &["add", "--", "source.txt", "separate.txt"]);
        run(root, &["commit", "--quiet", "-m", "Initial"]);
        folder
    }

    #[test]
    fn exports_and_applies_binary_and_text_patches_without_overwriting() {
        let source = repository();
        let target = repository();
        let root = source.path();
        let note = root.join("source.txt");
        fs::write(&note, "staged edit\n").unwrap();
        run(root, &["add", "--", "source.txt"]);
        fs::write(&note, "working edit\n").unwrap();
        let binary = vec![0, 0xff, 0x01, 0x02];
        fs::write(root.join("new.bin"), &binary).unwrap();
        let repo = repository::snapshot(root).unwrap().unwrap();
        let cancel = Cancellation::default();
        let paths = ["source.txt", "new.bin"].map(PathBuf::from);
        let patch = root.join("change.patch");
        export_patch(&repo, &paths, &patch, &cancel).unwrap();
        let bytes = fs::read(&patch).unwrap();
        assert!(export_patch(&repo, &paths, &patch, &cancel).is_err());
        assert_eq!(fs::read(&patch).unwrap(), bytes);
        assert!(display_text(&run(root, &["diff", "--cached"])).contains("staged edit"));

        let target_repo = repository::snapshot(target.path()).unwrap().unwrap();
        let (reviewed, summary) = PatchInput::File(patch)
            .preview(&target_repo.root, &cancel)
            .unwrap();
        assert!(summary.contains("new.bin") && summary.contains("source.txt"));
        let job = Job {
            origin: Origin::new(&target_repo),
            task: Task::Apply(reviewed),
        };
        job.apply(target.path(), Some(&target_repo.root), &cancel)
            .unwrap();
        assert_eq!(fs::read(target.path().join("new.bin")).unwrap(), binary);
        assert_eq!(
            fs::read_to_string(target.path().join("source.txt")).unwrap(),
            "working edit\n"
        );
    }

    #[test]
    fn rollback_refuses_stale_review_and_keeps_unselected_changes() {
        let folder = repository();
        let root = folder.path();
        let path = root.join("source.txt");
        let other = root.join("separate.txt");
        fs::write(&path, "selected staged\n").unwrap();
        fs::write(&other, "unselected\n").unwrap();
        run(root, &["add", "--", "source.txt", "separate.txt"]);
        let repo = repository::snapshot(root).unwrap().unwrap();
        let paths = vec![PathBuf::from("source.txt")];
        let cancel = Cancellation::default();
        let prepare = || Job {
            origin: Origin::new(&repo),
            task: Task::Rollback {
                reviewed: Review::load(&repo.root, &paths, &cancel).unwrap(),
                paths: paths.clone(),
            },
        };
        let stale = prepare();
        fs::write(&path, "external change\n").unwrap();
        assert!(stale.apply(root, Some(&repo.root), &cancel).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "external change\n");

        prepare().apply(root, Some(&repo.root), &cancel).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
        assert_eq!(fs::read_to_string(&other).unwrap(), "unselected\n");
        assert_eq!(
            run(root, &["diff", "--cached", "--name-only"]),
            b"separate.txt\n"
        );
        assert!(display_text(&run(root, &["stash", "list"])).contains("Sill rollback backup"));
        assert_eq!(
            run(root, &["stash", "show", "--name-only", "stash@{0}"]),
            b"source.txt\n"
        );
        assert_eq!(
            run(root, &["diff", "--name-only", "stash@{0}^1", "stash@{0}^2"]),
            b"source.txt\n"
        );
    }
}
