use super::{
    GitPanel,
    repository::{Mutation, Repository, Result},
    workflows::Cancellation,
};
use crate::{
    icons::{self, Icon},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

mod commands;
pub(super) use commands::Job;
pub(super) use commands::protect_untracked_files;
use commands::{Details, Load, RepoCommand, ResetMode, TreeTarget};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Branches,
    NewBranch,
    NewTag,
    ResetHead,
    NewWorktree,
    Worktrees,
    ManageRemotes,
    Clone,
    ExternalLog,
    Unshallow,
}

impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::Branches => "Branches",
            Self::NewBranch => "New Branch",
            Self::NewTag => "New Tag",
            Self::ResetHead => "Reset HEAD",
            Self::NewWorktree => "New Worktree",
            Self::Worktrees => "Worktrees",
            Self::ManageRemotes => "Manage Remotes",
            Self::Clone => "Clone Repository",
            Self::ExternalLog => "Open External Git Repository Log",
            Self::Unshallow => "Unshallow Repository",
        }
    }
}

pub(super) struct Dialog {
    action: Action,
    root: Option<PathBuf>,
    primary: String,
    secondary: String,
    message: String,
    target: TreeTarget,
    mode: ResetMode,
    remote_edit: RemoteEdit,
    saving_remote: bool,
    remote_feedback: Option<String>,
    checked: bool,
    choice: Option<String>,
    selected_worktree: Option<PathBuf>,
    details: Option<Details>,
    detail: Option<super::diff_view::Patch>,
    loading: Option<Pending>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteEdit {
    Add,
    Rename,
    SetUrl,
    Remove,
}

struct Pending {
    result: Receiver<Result<Details>>,
    cancellation: Cancellation,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

enum Input {
    Run(Job),
    Load(Load),
    Open(PathBuf),
    SelectBranch(String),
    NewBranch,
    Close,
}

impl GitPanel {
    pub(super) fn open_ref_from(&mut self, action: Action, revision: String, ctx: &egui::Context) {
        self.open_refs(action, ctx);
        if let Some(window) = &mut self.refs_menu {
            window.secondary = revision;
        }
    }

    pub(super) fn checkout_log_branch(&mut self, branch: super::log::Branch, ctx: &egui::Context) {
        let Some(repo) = self.repository() else {
            return;
        };
        let command = if branch.remote {
            let Some(reference) = branch.reference() else {
                return;
            };
            RepoCommand::TrackRemoteBranch(reference.to_owned())
        } else {
            RepoCommand::Switch(branch.label)
        };
        self.submit_action(Some(Mutation::MenuRefs(Job::for_repo(repo, command))), ctx);
    }

    pub(crate) fn refs_enabled(&self, action: Action, _dirty: bool) -> bool {
        if action == Action::ExternalLog {
            return true;
        }
        let idle = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        if action == Action::Clone {
            return idle;
        }
        self.repository().is_some_and(|repo| match action {
            Action::Branches | Action::Worktrees => true,
            Action::ManageRemotes => idle,
            Action::NewBranch => idle && repo.operation.is_none(),
            Action::NewTag | Action::NewWorktree => idle && repo.head.is_some(),
            Action::ResetHead => idle && repo.head.is_some() && repo.operation.is_none(),
            Action::Unshallow => idle && !repo.remotes.is_empty(),
            Action::Clone | Action::ExternalLog => unreachable!(),
        })
    }

    pub(crate) fn clone_from(&mut self, url: String, ctx: &egui::Context) {
        self.open_refs(Action::Clone, ctx);
        if let Some(window) = &mut self.refs_menu {
            window.primary = url;
        }
    }

    pub(crate) fn open_refs(&mut self, action: Action, ctx: &egui::Context) {
        let root = self.repository().map(|repo| repo.root.clone());
        let mut window = Dialog {
            action,
            root: root.clone(),
            primary: if action == Action::ManageRemotes
                && self
                    .repository()
                    .is_some_and(|repo| repo.remotes.is_empty())
            {
                "origin".into()
            } else {
                String::new()
            },
            secondary: match action {
                Action::NewTag | Action::NewWorktree => "HEAD".into(),
                _ => String::new(),
            },
            message: String::new(),
            target: TreeTarget::Detached,
            mode: ResetMode::Mixed,
            remote_edit: RemoteEdit::Add,
            saving_remote: false,
            remote_feedback: None,
            checked: matches!(
                action,
                Action::NewBranch | Action::Clone | Action::NewWorktree
            ),
            choice: None,
            selected_worktree: None,
            details: None,
            detail: None,
            loading: None,
        };
        if let Some(root) = root {
            let load = match action {
                Action::Worktrees => Some(Load::Worktrees(root)),
                Action::ManageRemotes | Action::Unshallow => Some(Load::Remotes(root)),
                _ => None,
            };
            if let Some(load) = load {
                window.request(load, ctx);
            }
        }
        self.refs_menu = Some(window);
        ctx.request_repaint();
    }

    pub(crate) fn show_refs(&mut self, ctx: &egui::Context, dirty: bool) {
        let Some(mut window) = self.refs_menu.take() else {
            return;
        };
        window.poll(ctx);
        let repo = self
            .repository()
            .filter(|repo| Some(&repo.root) == window.root.as_ref());
        let idle = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let response = dialog::show(ctx, egui::Id::new("git-repository-menu"), 570.0, |ui| {
            let mut input = if dialog::header(ui, window.action.title()) {
                Some(Input::Close)
            } else {
                None
            };
            if let Some(message) = &window.remote_feedback {
                ui.label(message);
            }
            if window.saving_remote {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Saving remote…");
                });
                return None;
            }
            if window.loading.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading Git repository…");
                });
            }
            if input.is_none() {
                input = window.contents(ui, &self.project, repo, dirty, idle);
            }
            input
        });
        let should_close = response.should_close();
        match response.inner {
            Some(Input::Run(job)) => {
                if window.action == Action::ManageRemotes {
                    window.saving_remote = true;
                    window.remote_feedback = None;
                    self.refs_menu = Some(window);
                }
                self.action = Some(Mutation::MenuRefs(job));
                self.feedback = None;
                ctx.request_repaint();
            }
            Some(Input::Load(load)) => {
                window.request(load, ctx);
                self.refs_menu = Some(window);
            }
            Some(Input::Open(path)) => self.menu_open_project = Some(path),
            Some(Input::NewBranch) => self.open_refs(Action::NewBranch, ctx),
            Some(Input::SelectBranch(branch)) => {
                window.choice = Some(branch);
                self.refs_menu = Some(window);
            }
            Some(Input::Close) => (),
            None if !should_close || window.saving_remote => self.refs_menu = Some(window),
            None => (),
        }
    }
    pub(super) fn finish_remote_edit(&mut self, ctx: &egui::Context, result: &Result<String>) {
        let Some(window) = self
            .refs_menu
            .as_mut()
            .filter(|window| window.saving_remote)
        else {
            return;
        };
        window.saving_remote = false;
        if let Ok(message) = result {
            window.remote_feedback = Some(message.clone());
            window.details = None;
            window.choice = None;
            window.primary.clear();
            window.secondary.clear();
            window.checked = false;
            if let Some(root) = window.root.clone() {
                window.request(Load::Remotes(root), ctx);
            }
        }
    }
}

impl Dialog {
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.loading else {
            return;
        };
        match pending.result.try_recv() {
            Ok(Ok(Details::Commit(detail))) => self.detail = Some(detail),
            Ok(Ok(details)) => self.details = Some(details),
            Ok(Err(error)) => super::toast::report(ctx, error),
            Err(TryRecvError::Disconnected) => super::toast::report(ctx, "The Git worker stopped."),
            Err(TryRecvError::Empty) => return,
        };
        self.loading = None;
    }

    fn request(&mut self, load: Load, ctx: &egui::Context) {
        self.detail = None;
        let (sender, result) = mpsc::channel();
        let cancellation = Cancellation::default();
        let cancel = cancellation.clone();
        let worker_ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let worker = std::thread::Builder::new()
            .name("sill-git-menu-read".into())
            .spawn(move || {
                let _ = sender.send(load.read(&cancel));
                worker_ctx.request_repaint_of(viewport);
            });
        match worker {
            Ok(_) => {
                self.loading = Some(Pending {
                    result,
                    cancellation,
                })
            }
            Err(error) => {
                super::toast::report(
                    ctx,
                    format!("Couldn’t start reading Git repository. {error}"),
                );
            }
        }
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        project: &Path,
        repo: Option<&Repository>,
        dirty: bool,
        idle: bool,
    ) -> Option<Input> {
        if self.action == Action::Clone {
            return self.clone_form(ui, project, idle);
        }
        if self.action == Action::ExternalLog {
            return self.external_log(ui, project);
        }
        let Some(repo) = repo else {
            ui.label("The Git repository changed. Close this dialog and retry.");
            return None;
        };
        match self.action {
            Action::Branches => self.branches(ui, repo, idle && !dirty),
            Action::NewBranch => self.new_branch(ui, repo, idle, dirty),
            Action::NewTag => self.new_tag(ui, repo, idle),
            Action::ResetHead => self.reset(ui, repo, idle, dirty),
            Action::NewWorktree => self.new_worktree(ui, repo, idle),
            Action::Worktrees => self.worktrees(ui, repo, idle),
            Action::ManageRemotes => self.remotes(ui, repo, idle),
            Action::Unshallow => self.unshallow(ui, repo, idle),
            Action::Clone | Action::ExternalLog => unreachable!(),
        }
    }

    fn branches(&mut self, ui: &mut egui::Ui, repo: &Repository, idle: bool) -> Option<Input> {
        field(ui, "Filter", &mut self.primary, "Branch name", 1024);
        let filter = self.primary.to_lowercase();
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .max_height(list_height(ui))
            .show(ui, |ui| {
                for branch in repo
                    .branches
                    .iter()
                    .filter(|branch| branch.to_lowercase().contains(&filter))
                {
                    let current = !repo.detached && branch == &repo.branch;
                    if ui
                        .selectable_label(self.choice.as_ref() == Some(branch) || current, branch)
                        .on_hover_text(if current {
                            "Current branch"
                        } else {
                            "Select branch to switch"
                        })
                        .clicked()
                    {
                        chosen = Some(Input::SelectBranch(branch.clone()));
                    }
                }
            });
        let target = self.choice.as_ref().filter(|branch| {
            (repo.detached || *branch != &repo.branch) && repo.branches.contains(branch)
        });
        let ready = idle && repo.operation.is_none();
        dialog::footer(ui, |ui| {
            if submit(
                ui,
                Icon::Forward,
                "Switch Branch",
                ready && target.is_some(),
            ) && let Some(branch) = target
            {
                chosen = Some(Input::Run(Job::for_repo(
                    repo,
                    RepoCommand::Switch(branch.clone()),
                )));
            }
            if ui
                .add_enabled(
                    repo.operation.is_none(),
                    icons::action_button(Icon::Plus, "New Branch…"),
                )
                .clicked()
            {
                chosen = Some(Input::NewBranch);
            }
        });
        chosen
    }

    fn new_branch(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        idle: bool,
        dirty: bool,
    ) -> Option<Input> {
        field(ui, "Name", &mut self.primary, "New branch name", 1024);
        field(ui, "Start point", &mut self.secondary, "HEAD", 1024);
        ui.checkbox(&mut self.checked, "Switch to the new branch");
        if self.checked && dirty {
            ui.weak("Save editor changes before switching branches.");
        }
        let ready = idle
            && repo.operation.is_none()
            && !self.primary.trim().is_empty()
            && (!self.checked || !dirty);
        submit_row(ui, Icon::Plus, "Create Branch", ready).then(|| {
            Input::Run(Job::for_repo(
                repo,
                RepoCommand::NewBranch {
                    name: self.primary.trim().into(),
                    revision: head_default(&self.secondary),
                    switch: self.checked,
                },
            ))
        })
    }

    fn new_tag(&mut self, ui: &mut egui::Ui, repo: &Repository, idle: bool) -> Option<Input> {
        field(ui, "Name", &mut self.primary, "Tag name", 1024);
        field(ui, "Revision", &mut self.secondary, "HEAD", 1024);
        field(
            ui,
            "Annotation",
            &mut self.message,
            "Optional message",
            1024,
        );
        let ready = idle && repo.head.is_some() && !self.primary.trim().is_empty();
        submit_row(ui, Icon::Tag, "Create Tag", ready).then(|| {
            Input::Run(Job::for_repo(
                repo,
                RepoCommand::NewTag {
                    name: self.primary.trim().into(),
                    revision: head_default(&self.secondary),
                    message: self.message.trim().into(),
                },
            ))
        })
    }

    fn reset(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        idle: bool,
        dirty: bool,
    ) -> Option<Input> {
        field(
            ui,
            "Revision",
            &mut self.primary,
            "Branch, tag, or commit",
            1024,
        );
        ui.horizontal_wrapped(|ui| {
            for mode in [
                ResetMode::Soft,
                ResetMode::Mixed,
                ResetMode::Hard,
                ResetMode::Keep,
            ] {
                if ui
                    .selectable_value(&mut self.mode, mode, mode.label())
                    .changed()
                {
                    self.checked = false;
                }
            }
        });
        ui.label(match self.mode {
            ResetMode::Soft => "Move HEAD and keep staged and working changes.",
            ResetMode::Mixed => "Move HEAD and replace the index. Keep working files.",
            ResetMode::Hard => "Move HEAD and replace the index and tracked working files.",
            ResetMode::Keep => "Move HEAD and update changed files that have no local edits.",
        });
        let safe_in_editor = !dirty || !self.mode.changes_worktree();
        if !safe_in_editor {
            ui.weak("Save editor changes before replacing working files.");
        }
        let target = self.primary.trim();
        let reviewed = if self.mode == ResetMode::Hard {
            if let Some(Details::Reset(review)) = &self.details
                && review.target == target
            {
                if review.status.is_empty() {
                    ui.label("The index and tracked working files are clean.");
                } else {
                    ui.label("Tracked changes this reset discards");
                    egui::ScrollArea::vertical()
                        .max_height(list_height(ui).min(100.0))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(&review.status).monospace());
                        });
                }
                true
            } else {
                if submit_row(
                    ui,
                    Icon::Diff,
                    "Review Changes",
                    idle && safe_in_editor && !target.is_empty() && self.loading.is_none(),
                ) {
                    self.checked = false;
                    self.details = None;
                    return Some(Input::Load(Load::Reset(repo.root.clone(), target.into())));
                }
                false
            }
        } else {
            true
        };
        if !reviewed {
            return None;
        }
        ui.checkbox(
            &mut self.checked,
            "Confirm moving HEAD to the selected revision",
        );
        let ready = idle
            && safe_in_editor
            && repo.operation.is_none()
            && self.checked
            && !target.is_empty();
        if !submit_row(ui, Icon::Undo, "Reset HEAD", ready) {
            return None;
        }
        let review = if self.mode == ResetMode::Hard
            && let Some(Details::Reset(review)) = self.details.take()
        {
            Some(Box::new(review))
        } else {
            None
        };
        Some(Input::Run(Job::for_repo(
            repo,
            RepoCommand::Reset {
                target: target.into(),
                mode: self.mode,
                review,
            },
        )))
    }

    fn new_worktree(&mut self, ui: &mut egui::Ui, repo: &Repository, idle: bool) -> Option<Input> {
        field(
            ui,
            "Directory",
            &mut self.primary,
            "New worktree path",
            4096,
        );
        ui.horizontal_wrapped(|ui| {
            for (target, label) in [
                (TreeTarget::Detached, "Detached HEAD"),
                (TreeTarget::ExistingBranch, "Existing Branch"),
                (TreeTarget::NewBranch, "New Branch"),
            ] {
                if ui
                    .selectable_value(&mut self.target, target, label)
                    .changed()
                {
                    self.choice = None;
                }
            }
        });
        match self.target {
            TreeTarget::ExistingBranch => {
                choose(
                    ui,
                    "git-worktree-branch",
                    "Branch",
                    &mut self.choice,
                    repo.branches.iter().map(String::as_str),
                );
            }
            TreeTarget::NewBranch | TreeTarget::Detached => {
                field(ui, "Start point", &mut self.secondary, "HEAD", 1024);
                if self.target == TreeTarget::NewBranch {
                    field(
                        ui,
                        "Branch name",
                        &mut self.message,
                        "New branch name",
                        1024,
                    );
                }
            }
        }
        let directory = joined_path(&repo.root, &self.primary);
        let ready = idle
            && repo.head.is_some()
            && directory.is_some()
            && match self.target {
                TreeTarget::Detached => true,
                TreeTarget::ExistingBranch => self
                    .choice
                    .as_ref()
                    .is_some_and(|branch| repo.branches.contains(branch)),
                TreeTarget::NewBranch => !self.message.trim().is_empty(),
            };
        ui.checkbox(&mut self.checked, "Open worktree as a project");
        if submit_row(ui, Icon::NewFolder, "Create Worktree", ready)
            && let Some(directory) = directory
        {
            let branch = match self.target {
                TreeTarget::NewBranch => self.message.trim().into(),
                TreeTarget::ExistingBranch => self.choice.clone().unwrap_or_default(),
                TreeTarget::Detached => String::new(),
            };
            return Some(Input::Run(Job::for_repo(
                repo,
                RepoCommand::NewWorktree {
                    directory,
                    target: self.target,
                    branch,
                    revision: head_default(&self.secondary),
                    open: self.checked,
                },
            )));
        }
        None
    }

    fn worktrees(&mut self, ui: &mut egui::Ui, repo: &Repository, idle: bool) -> Option<Input> {
        let mut request = None;
        if let Some(Details::Worktrees(worktrees)) = &self.details {
            egui::ScrollArea::vertical()
                .max_height(list_height(ui))
                .show(ui, |ui| {
                    for tree in worktrees {
                        ui.group(|ui| {
                            ui.label(tree.path.display().to_string());
                            ui.weak(&tree.description);
                            ui.horizontal_wrapped(|ui| {
                                if ui.add(icons::button(Icon::Project, "Open Project")).clicked() {
                                    request = Some(Input::Open(tree.path.clone()));
                                }
                                if ui.add(icons::button(Icon::Copy, "Copy Path")).clicked() {
                                    ui.ctx().copy_text(tree.path.to_string_lossy().into_owned());
                                }
                                let open = crate::app::has_open_project_in(ui.ctx(), &tree.path);
                                let manageable =
                                    idle && !tree.primary && !tree.locked && tree.path != repo.root && !open;
                                if ui
                                    .add_enabled(manageable, icons::action_button(Icon::Trash, "Remove…"))
                                    .on_disabled_hover_text(if open {
                                        "Close the Sill projects in this worktree before removing it."
                                    } else {
                                        "Choose an unlocked linked worktree after the Git task finishes."
                                    })
                                    .clicked()
                                {
                                    self.selected_worktree = Some(tree.path.clone());
                                    self.checked = false;
                                }
                            });
                        });
                    }
                });
            if let Some(tree) = worktrees.iter().find(|tree| {
                self.selected_worktree.as_ref() == Some(&tree.path)
                    && !tree.primary
                    && !tree.locked
                    && tree.path != repo.root
            }) {
                ui.checkbox(&mut self.checked, format!("Remove {}", tree.path.display()));
                let open = crate::app::has_open_project_in(ui.ctx(), &tree.path);
                if open {
                    ui.weak("Close the Sill projects in this worktree before removing it.");
                }
                if submit_row(
                    ui,
                    Icon::Trash,
                    "Remove Worktree",
                    idle && self.checked && !open,
                ) {
                    request = Some(Input::Run(Job::for_repo(
                        repo,
                        RepoCommand::RemoveWorktree(tree.path.clone()),
                    )));
                }
            }
        }
        if self.loading.is_none() && ui.add(icons::button(Icon::Refresh, "Refresh")).clicked() {
            request = Some(Input::Load(Load::Worktrees(repo.root.clone())));
        }
        request
    }

    fn remotes(&mut self, ui: &mut egui::Ui, repo: &Repository, idle: bool) -> Option<Input> {
        let remotes = match &self.details {
            Some(Details::Remotes { remotes, .. }) => remotes.as_slice(),
            _ => &[],
        };
        let selected = self
            .choice
            .as_ref()
            .and_then(|choice| remotes.iter().find(|remote| &remote.name == choice));
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .max_height(list_height(ui).min(135.0))
            .show(ui, |ui| {
                for remote in remotes {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .selectable_label(
                                selected.is_some_and(|item| item.name == remote.name),
                                &remote.name,
                            )
                            .clicked()
                        {
                            clicked = Some(remote.name.clone());
                        }
                        ui.weak(remote.display_url());
                    });
                }
            });
        if let Some(clicked) = clicked {
            self.choice = Some(clicked);
            self.primary.clear();
            self.secondary.clear();
            self.checked = false;
        }
        let Some(Details::Remotes { .. }) = &self.details else {
            return (self.loading.is_none()
                && ui
                    .add(icons::button(Icon::Refresh, "Reload Remotes"))
                    .clicked())
            .then(|| Input::Load(Load::Remotes(repo.root.clone())));
        };
        ui.horizontal_wrapped(|ui| {
            for (mode, label) in [
                (RemoteEdit::Add, "Add"),
                (RemoteEdit::Rename, "Rename"),
                (RemoteEdit::SetUrl, "Change URL"),
                (RemoteEdit::Remove, "Remove"),
            ] {
                if ui
                    .selectable_value(&mut self.remote_edit, mode, label)
                    .changed()
                {
                    self.primary.clear();
                    self.secondary.clear();
                    self.checked = false;
                }
            }
        });
        let name = self.choice.clone();
        if self.remote_edit != RemoteEdit::Add && name.is_none() {
            ui.label("Select a remote.");
            return None;
        }
        let (label, cmd) = match self.remote_edit {
            RemoteEdit::Add => {
                field(ui, "Name", &mut self.primary, "Remote name", 1024);
                field(
                    ui,
                    "Repository",
                    &mut self.secondary,
                    "URL or local Git path",
                    4096,
                );
                let name = self.primary.trim();
                let url = self.secondary.trim();
                (
                    "Add Remote",
                    (!name.is_empty() && !url.is_empty()).then(|| RepoCommand::RemoteAdd {
                        name: name.into(),
                        url: url.into(),
                    }),
                )
            }
            RemoteEdit::Rename => {
                field(ui, "New name", &mut self.primary, "Remote name", 1024);
                let name = self.primary.trim();
                (
                    "Rename Remote",
                    if name.is_empty() {
                        None
                    } else {
                        self.remote_change(RemoteChange::Rename(name.into()))
                    },
                )
            }
            RemoteEdit::SetUrl => {
                field(
                    ui,
                    "New repository",
                    &mut self.primary,
                    "URL or local Git path",
                    4096,
                );
                let url = self.primary.trim();
                (
                    "Change URL",
                    if url.is_empty() {
                        None
                    } else {
                        self.remote_change(RemoteChange::SetUrl(url.into()))
                    },
                )
            }
            RemoteEdit::Remove => {
                ui.checkbox(
                    &mut self.checked,
                    "Remove this remote and its tracking refs",
                );
                (
                    "Remove Remote",
                    if self.checked {
                        self.remote_change(RemoteChange::Remove)
                    } else {
                        None
                    },
                )
            }
        };
        let icon = match self.remote_edit {
            RemoteEdit::Add => Icon::Plus,
            RemoteEdit::Rename | RemoteEdit::SetUrl => Icon::Edit,
            RemoteEdit::Remove => Icon::Trash,
        };
        if submit_row(ui, icon, label, idle && cmd.is_some())
            && let Some(cmd) = cmd
        {
            return Some(Input::Run(Job::for_repo(repo, cmd)));
        }
        None
    }

    fn remote_change(&self, change: RemoteChange) -> Option<RepoCommand> {
        let name = self.choice.as_ref()?;
        let Details::Remotes { remotes, .. } = self.details.as_ref()? else {
            return None;
        };
        let remote = remotes.iter().find(|remote| &remote.name == name)?;
        let name = remote.name.clone();
        let expected = remote.url.clone();
        Some(match change {
            RemoteChange::Rename(new_name) => RepoCommand::RemoteRename {
                name,
                expected,
                new_name,
            },
            RemoteChange::SetUrl(url) => RepoCommand::RemoteSetUrl {
                name,
                expected,
                url,
            },
            RemoteChange::Remove => RepoCommand::RemoteRemove { name, expected },
        })
    }

    fn unshallow(&mut self, ui: &mut egui::Ui, repo: &Repository, idle: bool) -> Option<Input> {
        let Some(Details::Remotes { remotes, shallow }) = &self.details else {
            return (self.loading.is_none()
                && ui
                    .add(icons::button(Icon::Refresh, "Reload Repository"))
                    .clicked())
            .then(|| Input::Load(Load::Remotes(repo.root.clone())));
        };
        if !shallow {
            ui.label("This repository already has full history.");
            return None;
        }
        ui.label("Fetch the remaining history from a remote.");
        if self.choice.is_none() {
            self.choice = super::primary_remote(repo).cloned();
        }
        choose(
            ui,
            "git-unshallow-remote",
            "Remote",
            &mut self.choice,
            remotes.iter().map(|remote| remote.name.as_str()),
        );
        let target = remotes
            .iter()
            .find(|remote| self.choice.as_ref() == Some(&remote.name));
        if submit_row(
            ui,
            Icon::Fetch,
            "Fetch Full History",
            idle && target.is_some(),
        ) && let Some(remote) = target
        {
            return Some(Input::Run(Job::for_repo(
                repo,
                RepoCommand::Unshallow {
                    remote: remote.name.clone(),
                    expected: remote.url.clone(),
                },
            )));
        }
        None
    }

    fn clone_form(&mut self, ui: &mut egui::Ui, project: &Path, idle: bool) -> Option<Input> {
        field(
            ui,
            "Repository",
            &mut self.primary,
            "URL or local Git path",
            4096,
        );
        field(
            ui,
            "Destination",
            &mut self.secondary,
            "New project directory",
            4096,
        );
        let destination = joined_path(project, &self.secondary);
        if let Some(path) = &destination {
            ui.weak(path.display().to_string());
        }
        ui.checkbox(&mut self.checked, "Open cloned repository as a project");
        if submit_row(
            ui,
            Icon::Fetch,
            "Clone",
            idle && !self.primary.trim().is_empty() && destination.is_some(),
        ) && let Some(directory) = destination
        {
            return Some(Input::Run(Job::clone_repo(
                self.primary.trim().into(),
                directory,
                self.checked,
            )));
        }
        None
    }

    fn external_log(&mut self, ui: &mut egui::Ui, project: &Path) -> Option<Input> {
        field(
            ui,
            "Repository directory",
            &mut self.primary,
            "Path to a Git worktree",
            4096,
        );
        if ui
            .add_enabled(
                self.loading.is_none() && !self.primary.trim().is_empty(),
                icons::action_button(Icon::History, "Open Log"),
            )
            .clicked()
            && let Some(path) = joined_path(project, &self.primary)
        {
            self.details = None;
            return Some(Input::Load(Load::ExternalLog(path)));
        }
        let Some(Details::Log { root, commits }) = &self.details else {
            return None;
        };
        ui.weak(root.display().to_string());
        let height = (list_height(ui) - if commits.has_older { 22.0 } else { 0.0 }).max(56.0);
        let clicked = commits
            .ui(
                ui,
                super::log::ListView {
                    salt: "external-repo-commits",
                    selected: self.choice.as_deref(),
                    jump: None,
                    search: "",
                },
                if self.detail.is_some() {
                    height * 0.45
                } else {
                    height
                },
            )
            .map(|id| {
                self.choice = Some(id.clone());
                Input::Load(Load::ExternalCommit(root.clone(), id))
            });
        if commits.has_older {
            ui.weak(format!("Showing the latest {} commits", commits.rows.len()));
        }
        if let Some(detail) = &self.detail {
            ui.separator();
            ui.allocate_ui(egui::vec2(ui.available_width(), height * 0.5), |ui| {
                ui.set_max_height(height * 0.5);
                detail.ui(ui, "external-commit-details");
            });
        }
        clicked
    }
}

enum RemoteChange {
    Rename(String),
    SetUrl(String),
    Remove,
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, limit: usize) {
    let label = ui.label(label);
    ui.add(
        theme::text_field(value)
            .hint_text(hint)
            .char_limit(limit)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(label.id);
}

fn submit(ui: &mut egui::Ui, icon: Icon, label: &str, enabled: bool) -> bool {
    icons::primary_action(ui, enabled, icon, label).clicked()
}

fn submit_row(ui: &mut egui::Ui, icon: Icon, label: &str, enabled: bool) -> bool {
    dialog::footer(ui, |ui| submit(ui, icon, label, enabled))
}

fn choose<'a>(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    choice: &mut Option<String>,
    names: impl Iterator<Item = &'a str>,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        egui::ComboBox::from_id_salt(id)
            .selected_text(choice.as_deref().unwrap_or("Select…"))
            .show_ui(ui, |ui| {
                for name in names {
                    if ui
                        .selectable_label(choice.as_deref() == Some(name), name)
                        .clicked()
                    {
                        *choice = Some(name.into());
                    }
                }
            });
    });
}

fn joined_path(parent: &Path, input: &str) -> Option<PathBuf> {
    let path = input.trim();
    (!path.is_empty()).then(|| parent.join(crate::app::expand_path(path)))
}

fn head_default(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        "HEAD".into()
    } else {
        trimmed.into()
    }
}

fn list_height(ui: &egui::Ui) -> f32 {
    dialog::remaining_height(ui, 128.0).clamp(72.0, 360.0)
}
