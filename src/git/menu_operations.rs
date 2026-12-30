use super::{
    GitPanel, menu_changes, menu_history, menu_refs,
    repository::{self, ChangeKind, Mutation, Operation, Repository, Result, Selection},
    workflows::{Cancellation, execute},
};
use crate::{
    icons::{self, Icon},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuAction {
    Refs(menu_refs::Action),
    Changes(menu_changes::Action),
    History(menu_history::Action),
    Integrate,
    Merge,
    Rebase,
    ContinueMerge,
    AbortMerge,
    AbortRebase,
    ContinueRebase,
    SkipRebase,
    ResolveConflicts,
    RevertResolved,
    AbortRevert,
    ContinueCherryPick,
    AbortCherryPick,
    Initialize,
    CommitMode,
}

impl MenuAction {
    pub(crate) fn icon(self) -> Icon {
        use menu_changes::Action as Changes;
        use menu_history::Action as History;
        use menu_refs::Action as Refs;
        match self {
            Self::Refs(Refs::NewBranch | Refs::NewWorktree) | Self::History(History::Add) => {
                Icon::Plus
            }
            Self::Refs(Refs::NewTag) => Icon::Tag,
            Self::Refs(Refs::Branches) | Self::Initialize => Icon::Git,
            Self::Refs(Refs::Worktrees) | Self::CommitMode => Icon::Split,
            Self::Refs(Refs::ManageRemotes) => Icon::Configure,
            Self::Refs(Refs::ResetHead)
            | Self::Changes(Changes::Rollback)
            | Self::RevertResolved => Icon::Undo,
            Self::Refs(Refs::Clone | Refs::Unshallow) => Icon::Fetch,
            Self::Refs(Refs::ExternalLog)
            | Self::History(History::FileHistory | History::SelectionHistory) => Icon::History,
            Self::Changes(Changes::CreatePatch) => Icon::Save,
            Self::Changes(Changes::ApplyPatch | Changes::ApplyClipboardPatch) => Icon::Paste,
            Self::Changes(Changes::Shelve | Changes::ShowShelf) => Icon::Save,
            Self::Changes(Changes::ChangesDiagram) => Icon::Code,
            Self::History(History::CommitFile) | Self::ContinueMerge => Icon::Commit,
            Self::History(
                History::CompareHead | History::CompareRevision | History::CompareBranchOrTag,
            ) => Icon::Diff,
            Self::Integrate | Self::Merge | Self::ResolveConflicts => Icon::Merge,
            Self::Rebase => Icon::Rebase,
            Self::ContinueRebase | Self::ContinueCherryPick | Self::SkipRebase => Icon::Forward,
            Self::AbortMerge | Self::AbortRebase | Self::AbortRevert | Self::AbortCherryPick => {
                Icon::Stop
            }
        }
    }

    pub(crate) const ITEMS: &'static [(&'static str, Self)] = &[
        (
            "Unshallow Repository",
            Self::Refs(menu_refs::Action::Unshallow),
        ),
        ("Git Branches…", Self::Refs(menu_refs::Action::Branches)),
        ("New Git Branch…", Self::Refs(menu_refs::Action::NewBranch)),
        ("New Git Tag…", Self::Refs(menu_refs::Action::NewTag)),
        ("Reset Git HEAD…", Self::Refs(menu_refs::Action::ResetHead)),
        (
            "New Git Worktree…",
            Self::Refs(menu_refs::Action::NewWorktree),
        ),
        ("Git Worktrees…", Self::Refs(menu_refs::Action::Worktrees)),
        (
            "Manage Git Remotes…",
            Self::Refs(menu_refs::Action::ManageRemotes),
        ),
        (
            "Clone Git Repository…",
            Self::Refs(menu_refs::Action::Clone),
        ),
        (
            "Open External Git Repository Log…",
            Self::Refs(menu_refs::Action::ExternalLog),
        ),
        (
            "Create Patch from Local Changes…",
            Self::Changes(menu_changes::Action::CreatePatch),
        ),
        (
            "Apply Patch…",
            Self::Changes(menu_changes::Action::ApplyPatch),
        ),
        (
            "Apply Patch from Clipboard…",
            Self::Changes(menu_changes::Action::ApplyClipboardPatch),
        ),
        (
            "Shelve Changes…",
            Self::Changes(menu_changes::Action::Shelve),
        ),
        ("Show Shelf", Self::Changes(menu_changes::Action::ShowShelf)),
        (
            "Rollback Local Changes…",
            Self::Changes(menu_changes::Action::Rollback),
        ),
        (
            "Show Local Changes as UML",
            Self::Changes(menu_changes::Action::ChangesDiagram),
        ),
        (
            "Commit Current File…",
            Self::History(menu_history::Action::CommitFile),
        ),
        (
            "Add Current File to Git",
            Self::History(menu_history::Action::Add),
        ),
        (
            "Compare Current File with HEAD",
            Self::History(menu_history::Action::CompareHead),
        ),
        (
            "Compare Current File with Git Revision…",
            Self::History(menu_history::Action::CompareRevision),
        ),
        (
            "Compare Current File with Branch or Tag…",
            Self::History(menu_history::Action::CompareBranchOrTag),
        ),
        (
            "Show Git History for Current File",
            Self::History(menu_history::Action::FileHistory),
        ),
        (
            "Show Git History for Selection",
            Self::History(menu_history::Action::SelectionHistory),
        ),
        ("Integrate Git Branch…", Self::Integrate),
        ("Merge Git Branch…", Self::Merge),
        ("Rebase Git Branch…", Self::Rebase),
        ("Commit Git Merge", Self::ContinueMerge),
        ("Abort Git Merge", Self::AbortMerge),
        ("Abort Git Rebase", Self::AbortRebase),
        ("Continue Git Rebase", Self::ContinueRebase),
        ("Skip Git Rebase Commit", Self::SkipRebase),
        ("Resolve Git Conflicts…", Self::ResolveConflicts),
        ("Revert Git Conflict Resolution…", Self::RevertResolved),
        ("Abort Git Revert", Self::AbortRevert),
        ("Continue Git Cherry-Pick", Self::ContinueCherryPick),
        ("Abort Git Cherry-Pick", Self::AbortCherryPick),
        ("Create Git Repository…", Self::Initialize),
        ("Toggle Git Commit UI…", Self::CommitMode),
    ];

    pub(crate) fn needs_selection(self) -> bool {
        self == Self::History(menu_history::Action::SelectionHistory)
    }

    pub(crate) fn uses_commit_tool(self) -> bool {
        matches!(
            self,
            Self::ResolveConflicts
                | Self::History(menu_history::Action::Add | menu_history::Action::CommitFile)
        )
    }

    fn operation(self) -> Option<(Operation, bool)> {
        match self {
            Self::ContinueMerge => Some((Operation::Merge, true)),
            Self::AbortMerge => Some((Operation::Merge, false)),
            Self::ContinueRebase => Some((Operation::Rebase, true)),
            Self::AbortRebase | Self::SkipRebase => Some((Operation::Rebase, false)),
            Self::AbortRevert => Some((Operation::Revert, false)),
            Self::ContinueCherryPick => Some((Operation::CherryPick, true)),
            Self::AbortCherryPick => Some((Operation::CherryPick, false)),
            _ => None,
        }
    }
}

impl GitPanel {
    pub(super) fn open_integration(
        &mut self,
        strategy: Strategy,
        choose_strategy: bool,
        target: String,
        ctx: &egui::Context,
    ) {
        if let Some(repo) = self.repository()
            && let Some(head) = &repo.head
        {
            self.operations_menu = Some(Dialog::Integrate {
                origin: Origin {
                    branch: repo.branch.clone(),
                    head: head.clone(),
                },
                strategy,
                choose_strategy,
                target,
            });
            ctx.request_repaint();
        }
    }

    pub(crate) fn take_menu_open_project(&mut self) -> Option<PathBuf> {
        self.menu_open_project.take()
    }

    pub(crate) fn menu_open(&self) -> bool {
        self.operations_menu.is_some()
            || self.changes_menu.is_some()
            || self.history_menu.is_some()
            || self.refs_menu.is_some()
            || self.hosting.is_some()
    }

    pub(crate) fn menu_enabled(
        &self,
        action: MenuAction,
        dirty: bool,
        path: Option<&Path>,
        has_selection: bool,
    ) -> bool {
        if self.menu_open() || self.confirmation.is_some() || self.merge_editor.is_some() {
            return false;
        }
        let repo = self.repository();
        let available = !self.mutating && self.action.is_none();
        if let Some((operation, continuing)) = action.operation() {
            return available
                && !dirty
                && !self.has_merge_drafts()
                && repo.is_some_and(|repo| {
                    repo.operation == Some(operation)
                        && if action == MenuAction::SkipRebase {
                            repo.contains_kind(ChangeKind::Conflict)
                        } else {
                            !continuing || !repo.contains_kind(ChangeKind::Conflict)
                        }
                });
        }
        match action {
            MenuAction::Refs(action) => self.refs_enabled(action, dirty),
            MenuAction::Changes(action) => self.changes_enabled(action, dirty),
            MenuAction::History(action) => self.history_enabled(action, dirty, path, has_selection),
            MenuAction::Initialize => available && matches!(self.status, Some(Ok(None))),
            MenuAction::CommitMode => true,
            MenuAction::Integrate | MenuAction::Merge | MenuAction::Rebase => {
                available && !dirty && repo.is_some_and(super::can_update_branch)
            }
            MenuAction::ResolveConflicts => {
                repo.is_some_and(|repo| repo.contains_kind(ChangeKind::Conflict))
            }
            MenuAction::RevertResolved => {
                available
                    && !dirty
                    && !self.has_merge_drafts()
                    && repo.is_some_and(|repo| repo.operation.is_some())
            }
            _ => false,
        }
    }

    pub(crate) fn open_menu(
        &mut self,
        action: MenuAction,
        path: Option<&Path>,
        lines: Option<(usize, usize)>,
        ctx: &egui::Context,
    ) {
        if let Some((operation, continuing)) = action.operation() {
            let mutation = match action {
                MenuAction::SkipRebase => Mutation::SkipRebase,
                _ if continuing => Mutation::Continue(operation),
                _ => Mutation::Abort(operation),
            };
            self.submit_action(Some(mutation), ctx);
        } else {
            match action {
                MenuAction::Refs(action) => self.open_refs(action, ctx),
                MenuAction::Changes(action) => self.open_changes_menu(action, ctx),
                MenuAction::History(action) => self.open_history(action, path, lines, ctx),
                MenuAction::Initialize => self.operations_menu = Some(Dialog::Initialize),
                MenuAction::CommitMode => {
                    self.operations_menu = Some(Dialog::CommitMode {
                        modal: self.modal_commit,
                    })
                }
                MenuAction::Merge | MenuAction::Rebase | MenuAction::Integrate => {
                    self.open_integration(
                        if action == MenuAction::Rebase {
                            Strategy::Rebase
                        } else {
                            Strategy::Merge
                        },
                        action == MenuAction::Integrate,
                        String::new(),
                        ctx,
                    );
                }
                MenuAction::ResolveConflicts => {
                    let selection = self
                        .repository()
                        .and_then(|repo| {
                            repo.entries
                                .iter()
                                .find(|entry| entry.includes(ChangeKind::Conflict))
                        })
                        .map(|entry| Selection {
                            path: entry.path.clone(),
                            kind: ChangeKind::Conflict,
                        });
                    self.select(selection);
                    self.review_change = self.selected.is_some();
                }
                MenuAction::RevertResolved => {
                    if let Some(repo) = self.repository()
                        && let Some(operation) = repo.operation
                    {
                        self.operations_menu = Some(Dialog::RevertResolution(
                            ResolutionDialog::new(repo.root.clone(), operation, ctx),
                        ));
                    }
                }
                _ => {}
            }
        }
        ctx.request_repaint();
    }

    pub(crate) fn menu_ui(&mut self, ctx: &egui::Context, dirty: bool) {
        self.show_refs(ctx, dirty);
        self.show_changes_menu(ctx, dirty);
        self.show_history_menu(ctx, dirty);
        self.show_operations_menu(ctx, dirty);
        self.review_dialogs(ctx, dirty);
    }

    pub(super) fn open_commit_dialog(&mut self) {
        self.operations_menu = Some(Dialog::Commit { focus: true });
    }

    fn show_operations_menu(&mut self, ctx: &egui::Context, dirty: bool) {
        let Some(mut menu) = self.operations_menu.take() else {
            return;
        };
        let available = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let mut accept = false;
        let mut cancel = false;
        let mut mutation = None;
        let title = menu.title();
        let response = dialog::show(ctx, egui::Id::new("git-menu-operation"), 545.0, |ui| {
            dialog::heading(ui, title);
            match &mut menu {
                Dialog::Initialize => {
                    ui.label(format!("Initialize Git in {}.", self.project.display()));
                    let enabled = available && matches!(self.status, Some(Ok(None)));
                    (accept, cancel) = footer(ui, Icon::Git, "Initialize", enabled);
                    if accept {
                        mutation = Some(Mutation::Initialize);
                    }
                }
                Dialog::CommitMode { modal } => {
                    ui.radio_value(modal, false, "Commit tool window");
                    ui.radio_value(modal, true, "Commit dialog");
                    (accept, cancel) = footer(ui, Icon::Commit, "Apply", true);
                    if accept {
                        self.modal_commit = *modal;
                    }
                }
                Dialog::Commit { focus } => {
                    let repo = self
                        .status
                        .as_ref()
                        .and_then(|status| status.as_ref().ok())
                        .and_then(Option::as_ref);
                    let enabled = available
                        && repo.is_some_and(|repo| {
                            !repo.contains_kind(ChangeKind::Conflict)
                                && ((repo.operation.is_none()
                                    && repo.contains_kind(ChangeKind::Staged))
                                    || repo.operation == Some(Operation::Merge))
                        });
                    if let Some(repo) = repo {
                        egui::ScrollArea::vertical()
                            .max_height(160.0)
                            .show(ui, |ui| {
                                for entry in repo
                                    .entries
                                    .iter()
                                    .filter(|entry| entry.includes(ChangeKind::Staged))
                                {
                                    ui.label(entry.path.display().to_string());
                                }
                            });
                    }
                    if !enabled {
                        ui.weak("Stage files in the Commit tool window before committing.");
                    }
                    let input = ui.add(
                        theme::text_area(&mut self.commit_message)
                            .desired_rows(3)
                            .hint_text("Commit message")
                            .desired_width(f32::INFINITY),
                    );
                    if std::mem::take(focus) {
                        input.request_focus();
                    }
                    dialog::footer(ui, |ui| {
                        let commit = super::commit_button(ui, enabled, &self.commit_message);
                        let push =
                            super::commit_push_button(ui, repo, enabled, &self.commit_message);
                        mutation = commit.or(push);
                        accept = mutation.is_some();
                        cancel = ui
                            .add(icons::action_button(Icon::Close, "Cancel"))
                            .clicked();
                    });
                }
                Dialog::Integrate {
                    origin,
                    strategy,
                    choose_strategy,
                    target,
                } => {
                    if *choose_strategy {
                        ui.horizontal(|ui| {
                            ui.radio_value(strategy, Strategy::Merge, "Merge");
                            ui.radio_value(strategy, Strategy::Rebase, "Rebase");
                        });
                    }
                    ui.label(format!("Current branch: {}", origin.branch));
                    ui.add(
                        theme::text_field(target)
                            .hint_text("Branch, tag, or commit")
                            .char_limit(512)
                            .desired_width(f32::INFINITY),
                    );
                    if let Some(repo) = self.repository() {
                        egui::ComboBox::from_id_salt("git-integration-branch")
                            .selected_text("Choose a local branch")
                            .show_ui(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(170.0)
                                    .show(ui, |ui| {
                                        for branch in repo
                                            .branches
                                            .iter()
                                            .filter(|branch| *branch != &origin.branch)
                                        {
                                            ui.selectable_value(target, branch.clone(), branch);
                                        }
                                    });
                            });
                    }
                    ui.label(match strategy {
                        Strategy::Merge => "Git merges the chosen revision into the current branch.",
                        Strategy::Rebase => "Git reapplies current branch commits onto the chosen revision. Rewritten commits get new IDs.",
                    });
                    let enabled = available && !dirty && valid_revision(target.trim());
                    (accept, cancel) = footer(ui, strategy.icon(), strategy.label(), enabled);
                    if accept {
                        mutation = Some(Mutation::MenuOperation(Job::Integrate {
                            origin: origin.clone(),
                            strategy: *strategy,
                            target: target.trim().to_owned(),
                        }));
                    }
                }
                Dialog::RevertResolution(review) => {
                    review.poll(ctx);
                    ui.label(
                        "Choose a staged resolution to return the file to its conflicted state.",
                    );
                    let enabled = available && !dirty && !self.has_merge_drafts();
                    match &review.choices {
                        ResolutionChoices::Reading(..) => {
                            ui.spinner();
                        }
                        ResolutionChoices::Failed => {
                            ui.weak(
                                "Conflict resolutions unavailable. Close the dialog and retry.",
                            );
                        }
                        ResolutionChoices::Ready(paths) if paths.is_empty() => {
                            ui.weak("Git has no staged conflict resolutions to revert.");
                        }
                        ResolutionChoices::Ready(paths) => {
                            egui::ScrollArea::vertical()
                                .max_height(200.0)
                                .show(ui, |ui| {
                                    for path in paths.keys() {
                                        if ui
                                            .selectable_label(
                                                review.selected.as_ref() == Some(path),
                                                path.display().to_string(),
                                            )
                                            .clicked()
                                        {
                                            review.selected = Some(path.clone());
                                        }
                                    }
                                });
                        }
                    }
                    ui.label("This replaces the chosen staged resolution with the original merge conflict.");
                    (accept, cancel) = footer(
                        ui,
                        Icon::Undo,
                        "Recreate Conflict",
                        enabled && review.selected.is_some(),
                    );
                    if accept
                        && let ResolutionChoices::Ready(paths) = &review.choices
                        && let Some(path) = review.selected.take()
                        && let Some(records) = paths.get(&path)
                    {
                        mutation = Some(Mutation::MenuOperation(Job::RevertResolution {
                            expected_root: review.root.clone(),
                            operation: review.operation,
                            path,
                            records: records.clone(),
                        }));
                    }
                }
            }
        });
        if let Some(mutation) = mutation {
            self.submit_action(Some(mutation), ctx);
        }
        if !(accept || cancel || response.should_close()) {
            self.operations_menu = Some(menu);
        }
    }
}

fn footer(ui: &mut egui::Ui, icon: Icon, label: &str, enabled: bool) -> (bool, bool) {
    let (mut accept, mut cancel) = (false, false);
    dialog::footer(ui, |ui| {
        cancel = ui
            .add(icons::action_button(Icon::Close, "Cancel"))
            .clicked();
        accept = icons::primary_action(ui, enabled, icon, label).clicked();
    });
    (accept, cancel)
}

pub(super) enum Dialog {
    Initialize,
    CommitMode {
        modal: bool,
    },
    Commit {
        focus: bool,
    },
    Integrate {
        origin: Origin,
        strategy: Strategy,
        choose_strategy: bool,
        target: String,
    },
    RevertResolution(ResolutionDialog),
}

impl Dialog {
    fn title(&self) -> &'static str {
        match self {
            Self::Initialize => "Create Git Repository",
            Self::CommitMode { .. } => "Commit Interface",
            Self::Commit { .. } => "Commit Changes",
            Self::Integrate {
                choose_strategy: true,
                ..
            } => "Integrate Project",
            Self::Integrate { strategy, .. } => strategy.label(),
            Self::RevertResolution(_) => "Revert Conflict Resolution",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Origin {
    branch: String,
    head: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Strategy {
    Merge,
    Rebase,
}

impl Strategy {
    fn icon(self) -> Icon {
        match self {
            Self::Merge => Icon::Merge,
            Self::Rebase => Icon::Rebase,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge",
            Self::Rebase => "Rebase",
        }
    }
}

pub(super) struct ResolutionDialog {
    root: PathBuf,
    operation: Operation,
    choices: ResolutionChoices,
    selected: Option<PathBuf>,
}

type Resolutions = BTreeMap<PathBuf, Vec<Vec<u8>>>;

enum ResolutionChoices {
    Reading(Receiver<Result<Resolutions>>, Cancellation),
    Ready(Resolutions),
    Failed,
}

impl ResolutionDialog {
    fn new(root: PathBuf, operation: Operation, ctx: &egui::Context) -> Self {
        let (sender, receiver) = mpsc::channel();
        let cancel = Cancellation::default();
        let current_cancel = cancel.clone();
        let query_root = root.clone();
        let worker_ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let result = std::thread::Builder::new()
            .name("sill-git-resolve-undo".into())
            .spawn(move || {
                let _ = sender.send(resolutions(&query_root, None, &current_cancel));
                worker_ctx.request_repaint_of(viewport);
            });
        Self {
            root,
            operation,
            choices: match result {
                Ok(_) => ResolutionChoices::Reading(receiver, cancel),
                Err(error) => {
                    super::toast::report(ctx, error.to_string());
                    ResolutionChoices::Failed
                }
            },
            selected: None,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let ResolutionChoices::Reading(receiver, _) = &self.choices {
            self.choices = match receiver.try_recv() {
                Ok(Ok(paths)) => ResolutionChoices::Ready(paths),
                Ok(Err(error)) => {
                    super::toast::report(ctx, error);
                    ResolutionChoices::Failed
                }
                Err(TryRecvError::Disconnected) => {
                    super::toast::report(
                        ctx,
                        "The Git worker stopped. Close the dialog and retry.",
                    );
                    ResolutionChoices::Failed
                }
                Err(TryRecvError::Empty) => return,
            };
        }
    }
}

impl Drop for ResolutionDialog {
    fn drop(&mut self) {
        if let ResolutionChoices::Reading(_, cancellation) = &self.choices {
            cancellation.cancel();
        }
    }
}

#[derive(Debug)]
pub(super) enum Job {
    Integrate {
        origin: Origin,
        strategy: Strategy,
        target: String,
    },
    RevertResolution {
        expected_root: PathBuf,
        operation: Operation,
        path: PathBuf,
        records: Vec<Vec<u8>>,
    },
}

impl Job {
    pub(super) fn changes_worktree(&self) -> bool {
        true
    }

    pub(super) fn apply(
        self,
        _project: &Path,
        root: Option<&Path>,
        cancel: &Cancellation,
    ) -> Result<String> {
        let root = root.ok_or("The Git repository is unavailable.")?;
        let repo = repository::snapshot(root)?.ok_or("The Git repository is unavailable.")?;
        if repo.root != root {
            return Err("The repository moved. Refresh Git and retry.".into());
        }
        match self {
            Self::Integrate {
                origin,
                strategy,
                target,
            } => integrate(&repo, origin, strategy, &target, cancel),
            Self::RevertResolution {
                expected_root,
                operation,
                path,
                records,
            } => {
                if root != expected_root
                    || repo.operation != Some(operation)
                    || repo.entries.iter().any(|entry| {
                        entry.path == path
                            && (entry.includes(ChangeKind::Working)
                                || entry.includes(ChangeKind::Conflict))
                    })
                    || resolutions(root, Some(&path), cancel)?.get(&path) != Some(&records)
                {
                    return Err(
                        "The conflict resolution changed. Save or review the file and retry."
                            .into(),
                    );
                }
                let mut git = repository::command(root);
                git.args(["--literal-pathspecs", "checkout", "--merge", "--"])
                    .arg(&path);
                execute(git, cancel)?;
                Ok(format!("Restored conflict in {}.", path.display()))
            }
        }
    }
}

fn valid_revision(target: &str) -> bool {
    !target.is_empty() && !target.starts_with('-') && !target.chars().any(char::is_control)
}

fn integrate(
    repo: &Repository,
    origin: Origin,
    strategy: Strategy,
    target: &str,
    cancel: &Cancellation,
) -> Result<String> {
    if !super::can_update_branch(repo)
        || repo.branch != origin.branch
        || repo.head.as_deref() != Some(&origin.head)
    {
        return Err("The current branch or Git operation changed. Refresh and retry.".into());
    }
    if repo.contains_kind(ChangeKind::Staged) || repo.contains_kind(ChangeKind::Working) {
        return Err("Commit or stash local changes before integrating branches.".into());
    }
    if !valid_revision(target) {
        return Err("Choose a valid branch, tag, or commit.".into());
    }
    let mut resolve = repository::command(&repo.root);
    resolve.args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{target}^{{commit}}"),
    ]);
    let target_id = repository::display_text(&execute(resolve, cancel)?)
        .trim()
        .to_owned();
    if target_id.len() != 40 && target_id.len() != 64
        || !target_id.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("Git did not return a commit ID.".into());
    }
    let mut git = repository::command(&repo.root);
    match strategy {
        Strategy::Merge => git.args([
            "merge",
            "--no-edit",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--",
            &target_id,
        ]),
        Strategy::Rebase => git.env("GIT_EDITOR", "true").args([
            "-c",
            "rebase.updateRefs=false",
            "rebase",
            "--no-autostash",
            "--rebase-merges",
            "--",
            &target_id,
        ]),
    };
    execute(git, cancel)?;
    let message = match strategy {
        Strategy::Merge => format!("Merged {target} into {}.", origin.branch),
        Strategy::Rebase => format!("Rebased {} onto {target}.", origin.branch),
    };
    Ok(message)
}

fn resolutions(root: &Path, path: Option<&Path>, cancel: &Cancellation) -> Result<Resolutions> {
    let mut paths = index_records(root, "--resolve-undo", path, cancel)?;
    let names = paths.keys().cloned().collect::<Vec<_>>();
    for batch in names.chunks(64) {
        for (path, records) in index_records(root, "--stage", batch, cancel)? {
            if records.iter().any(|record| !record.ends_with(b" 0")) {
                paths.remove(&path);
            } else if let Some(resolution) = paths.get_mut(&path) {
                resolution.extend(records);
            }
        }
    }
    Ok(paths)
}

fn index_records(
    root: &Path,
    mode: &str,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
    cancel: &Cancellation,
) -> Result<Resolutions> {
    let mut git = repository::command(root);
    git.args(["--literal-pathspecs", "ls-files", mode, "-z", "--"])
        .args(
            paths
                .into_iter()
                .map(|path| path.as_ref().as_os_str().to_owned()),
        );
    let output = execute(git, cancel)?;
    if !output.is_empty() && !output.ends_with(b"\0") {
        return Err("Git returned an incomplete list of conflict resolutions.".into());
    }
    let mut paths: Resolutions = BTreeMap::new();
    for row in output
        .split(|&byte| byte == 0)
        .filter(|row| !row.is_empty())
    {
        let Some(tab) = row.iter().position(|&byte| byte == b'\t') else {
            return Err("Git returned an invalid conflict resolution.".into());
        };
        let path = PathBuf::from(repository::path_string(&row[tab + 1..]));
        if !path.as_os_str().is_empty()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            paths.entry(path).or_default().push(row[..tab].to_vec());
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    fn git(root: &Path, args: &[&str]) {
        let result = repository::command(root).args(args).output().unwrap();
        assert!(
            result.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    fn repository() -> io::Result<tempfile::TempDir> {
        let repo = tempfile::tempdir()?;
        git(repo.path(), &["init", "-b", "main"]);
        git(repo.path(), &["config", "commit.gpgsign", "false"]);
        git(repo.path(), &["config", "user.name", "Sill Test"]);
        git(
            repo.path(),
            &["config", "user.email", "sill@example.invalid"],
        );
        fs::write(repo.path().join("notes"), "base\n")?;
        git(repo.path(), &["add", "notes"]);
        git(repo.path(), &["commit", "-m", "Base"]);
        Ok(repo)
    }

    #[test]
    fn rebase_integrates_another_branch_and_rejects_a_stale_head() -> io::Result<()> {
        let repo = repository()?;
        let root = repo.path().canonicalize()?;
        git(&root, &["switch", "-c", "upstream"]);
        fs::write(root.join("upstream"), "upstream")?;
        git(&root, &["add", "upstream"]);
        git(&root, &["commit", "-m", "Upstream"]);
        git(&root, &["switch", "main"]);
        fs::write(root.join("main"), "main")?;
        git(&root, &["add", "main"]);
        git(&root, &["commit", "-m", "Main"]);
        let origin = Origin {
            branch: "main".into(),
            head: repository::revision(&root, "HEAD").unwrap(),
        };
        let job = |strategy| Job::Integrate {
            origin: origin.clone(),
            strategy,
            target: "upstream".into(),
        };
        let cancel = Cancellation::default();
        job(Strategy::Rebase)
            .apply(&root, Some(&root), &cancel)
            .unwrap();
        git(&root, &["merge-base", "--is-ancestor", "upstream", "HEAD"]);
        assert!(root.join("main").exists());
        assert!(root.join("upstream").exists());
        assert!(
            job(Strategy::Merge)
                .apply(&root, Some(&root), &cancel)
                .unwrap_err()
                .contains("changed")
        );
        Ok(())
    }

    #[test]
    fn resolved_conflict_can_be_reopened_after_reviewing_the_staged_version() -> io::Result<()> {
        let repo = repository()?;
        let root = repo.path().canonicalize()?;
        let file = root.join("notes");
        git(&root, &["switch", "-c", "other"]);
        fs::write(&file, "other\n")?;
        git(&root, &["commit", "-am", "Other"]);
        git(&root, &["switch", "main"]);
        fs::write(&file, "main\n")?;
        git(&root, &["commit", "-am", "Main"]);
        assert!(
            !repository::command(&root)
                .args(["merge", "other"])
                .status()?
                .success()
        );
        fs::write(&file, "first resolution\n")?;
        git(&root, &["add", "notes"]);
        let path = PathBuf::from("notes");
        let cancel = Cancellation::default();
        let fingerprint = || resolutions(&root, Some(&path), &cancel).unwrap()[&path].clone();
        let job = |records| Job::RevertResolution {
            expected_root: root.clone(),
            operation: Operation::Merge,
            path: path.clone(),
            records,
        };
        let reviewed = fingerprint();
        fs::write(&file, "new resolution\n")?;
        git(&root, &["add", "notes"]);
        assert!(job(reviewed).apply(&root, Some(&root), &cancel).is_err());
        assert_eq!(fs::read_to_string(&file)?, "new resolution\n");
        job(fingerprint())
            .apply(&root, Some(&root), &cancel)
            .unwrap();
        assert!(fs::read_to_string(&file)?.contains("<<<<<<<"));
        assert!(
            repository::snapshot(&root)
                .unwrap()
                .unwrap()
                .contains_kind(ChangeKind::Conflict)
        );
        Ok(())
    }
}
