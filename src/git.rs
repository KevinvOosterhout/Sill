use crate::theme::{self, dialog};
mod advanced_view;
pub(crate) type ReviewDrafts = std::collections::HashMap<String, advanced_view::ReviewDraft>;
mod changes_view;
mod checks;
pub(crate) use checks::Checks;
mod diff_view;
pub(crate) use diff_view::Patch as ReviewPatch;
mod groups;
mod hosting;
mod line_blame;
mod log;
mod menu_changes;
mod menu_history;
mod menu_operations;
mod menu_refs;
mod merge;
mod permalink;
mod repository;
pub(crate) use hosting::{Provider, ProviderAction};
pub(crate) use permalink::PendingLink;
mod toast;
mod workflows;

pub(crate) use menu_operations::MenuAction;
pub(crate) use menu_refs::Action as RefAction;
pub use repository::head_text;

use self::repository::{
    ChangeKind, Conflict, Mutation, MutationResult, Operation, Preview, Repository, Selection, Side,
};
use crate::{
    icons::{self, Icon},
    tool_window::{preview_frame, split},
};
use advanced_view::{Advanced, LogAction};
use eframe::egui::{self, RichText};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};
use workflows::{Cancellation, Data, Network, PullReview, PullStrategy, Query, Stash};

const REFRESH_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Copy)]
pub(crate) enum ShortcutAction {
    Commit,
    Pull,
    Push,
    Fetch,
}

pub struct GitPanel {
    pub(crate) checks: Checks,
    pub(crate) allow_checks: bool,
    project: PathBuf,
    status: Option<Result<Option<Repository>, String>>,
    file_statuses: HashMap<PathBuf, u8>,
    pub(crate) status_revision: u64,
    selected: Option<Selection>,
    file_selection: changes_view::FileSelection,
    preview: Option<Preview>,
    conflict_view: ConflictView,
    branch_filter: String,
    review_change: bool,
    commit_message: String,
    focus_commit_message: bool,
    feedback: Option<String>,
    line_blame: Option<line_blame::Request>,
    toasts: toast::Toasts,
    refresh_requested: bool,
    last_refresh: Option<Instant>,
    pending: Option<Receiver<Update>>,
    action: Option<Mutation>,
    mutating: bool,
    advanced: Advanced,
    current_query: Option<Query>,
    cancellation: Option<Cancellation>,
    confirmation: Option<Confirmation>,
    merge_drafts: HashMap<PathBuf, MergeDraft>,
    merge_editor: Option<PathBuf>,
    groups: groups::ChangeGroups,
    changes_menu: Option<menu_changes::Dialog>,
    history_menu: Option<menu_history::Dialog>,
    operations_menu: Option<menu_operations::Dialog>,
    refs_menu: Option<menu_refs::Dialog>,
    hosting: Option<hosting::Dialog>,
    menu_open_project: Option<PathBuf>,
    modal_commit: bool,
}

struct Update {
    refresh: Option<StatusRefresh>,
    mutation: Option<MutationResult>,
    committed: Option<String>,
    push_branch: Option<(PathBuf, String)>,
    query: Option<(Query, repository::Result<Data>)>,
    resolved: Option<PathBuf>,
    reviewed: Option<String>,
    advanced_changed: bool,
    aborted: bool,
    dropped_stash: Option<String>,
    open_project: Option<PathBuf>,
}

enum Confirmation {
    Action(Mutation),
    Pull(PullReview),
}

struct StatusRefresh {
    status: Result<Option<Repository>, String>,
    file_statuses: HashMap<PathBuf, u8>,
    selection: Option<Selection>,
    preview: Option<Preview>,
}

struct MergeDraft {
    original: String,
    text: String,
    stages: [Option<String>; 4],
    blocks: Vec<merge::Block>,
    dirty: bool,
}

impl MergeDraft {
    fn update(&mut self) {
        self.dirty = self.original != self.text;
        self.blocks = merge::blocks(&self.text);
    }
}

#[derive(Default)]
pub struct GitChanges {
    pub worktree: bool,
    pub head: bool,
    pub needs_attention: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
enum ConflictView {
    Base,
    #[default]
    Current,
    Incoming,
}

impl GitPanel {
    pub fn new(project_root: PathBuf) -> Self {
        let groups = groups::ChangeGroups::new(&project_root);
        Self {
            checks: Default::default(),
            allow_checks: false,
            project: project_root,
            status: None,
            file_statuses: HashMap::new(),
            status_revision: 0,
            selected: None,
            file_selection: changes_view::FileSelection::default(),
            preview: None,
            conflict_view: ConflictView::default(),
            branch_filter: String::new(),
            review_change: false,
            commit_message: String::new(),
            focus_commit_message: false,
            feedback: None,
            line_blame: None,
            toasts: toast::Toasts::default(),
            refresh_requested: true,
            last_refresh: None,
            pending: None,
            action: None,
            mutating: false,
            advanced: Advanced::default(),
            current_query: None,
            cancellation: None,
            confirmation: None,
            merge_drafts: HashMap::new(),
            merge_editor: None,
            groups,
            changes_menu: None,
            history_menu: None,
            operations_menu: None,
            refs_menu: None,
            hosting: None,
            menu_open_project: None,
            modal_commit: false,
        }
    }

    fn has_merge_drafts(&self) -> bool {
        self.merge_drafts.values().any(|draft| draft.dirty)
    }

    pub fn has_unsaved_drafts(&self) -> bool {
        self.has_merge_drafts()
            || self.advanced.has_review_drafts()
            || !self.commit_message.trim().is_empty()
    }

    pub(crate) fn modal_commit(&self) -> bool {
        self.modal_commit
    }

    pub(crate) fn set_modal_commit(&mut self, modal: bool) {
        self.modal_commit = modal;
    }

    pub(crate) fn cancel_activity(&self) {
        if let Some(cancel) = &self.cancellation {
            cancel.cancel();
        }
    }
    pub(crate) fn review_drafts(&self) -> ReviewDrafts {
        self.advanced.review_drafts.clone()
    }
    pub(crate) fn restore_drafts(&mut self, drafts: ReviewDrafts) {
        self.advanced.review_drafts = drafts;
    }
    pub fn has_cancellable_task(&self) -> bool {
        self.mutating && self.cancellation.is_some()
    }

    pub fn branch(&self) -> Option<&str> {
        self.repository().map(|repo| repo.branch.as_str())
    }

    pub(crate) fn repository_relative_path<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.strip_prefix(&self.repository()?.root).ok()
    }

    pub(crate) fn coverage_head(&self) -> Option<&str> {
        self.repository()?.head.as_deref()
    }

    pub(crate) fn changed(&self, path: &Path) -> bool {
        self.repository_relative_path(path)
            .is_some_and(|path| self.file_statuses.contains_key(path))
    }

    pub fn file_status(
        &self,
        path: &Path,
        colors: theme::UiPalette,
    ) -> Option<(&'static str, egui::Color32)> {
        let relative = self.repository_relative_path(path)?;
        let code = *self.file_statuses.get(relative)?;
        let (label, color) = status_description(code, colors);
        Some((label, if code == b'M' { colors.number } else { color }))
    }

    pub fn refresh(&mut self) {
        self.refresh_requested = true;
    }

    pub(crate) fn refresh_views(&mut self) {
        self.refresh();
        self.advanced.refresh();
    }

    pub(crate) fn show_log(&mut self) {
        self.advanced.go_to_log();
    }

    pub(crate) fn show_pull_requests(&mut self) {
        self.advanced.go_to_pull_requests();
    }

    pub(crate) fn show_blame(&mut self, path: &Path) {
        self.advanced.go_to_blame(path);
    }

    pub(crate) fn has_change_review(&self) -> bool {
        self.review_change && self.selected.is_some() && self.repository().is_some()
    }

    pub(crate) fn close_change_review(&mut self) {
        self.review_change = false;
    }

    pub(crate) fn active_diff_text(&self) -> Option<&str> {
        match &self.preview {
            Some(Preview::Diff(diff)) => Some(diff.patch.text()),
            _ => None,
        }
    }

    pub(crate) fn shortcut_enabled(&self, action: ShortcutAction, dirty: bool) -> bool {
        let Some(repo) = self.repository() else {
            return false;
        };
        match action {
            ShortcutAction::Commit => true,
            ShortcutAction::Fetch => {
                !self.mutating
                    && self.action.is_none()
                    && self.confirmation.is_none()
                    && primary_remote(repo).is_some()
            }
            ShortcutAction::Pull | ShortcutAction::Push => {
                !self.mutating
                    && self.action.is_none()
                    && self.confirmation.is_none()
                    && can_update_branch(repo)
                    && (matches!(action, ShortcutAction::Push)
                        || (!dirty && primary_remote(repo).is_some() && repo.push_target.is_some()))
            }
        }
    }

    pub(crate) fn prepare_shortcut(&mut self, action: ShortcutAction, ctx: &egui::Context) {
        if matches!(action, ShortcutAction::Commit) {
            self.refresh();
            ctx.request_repaint();
            if self.modal_commit {
                self.open_commit_dialog();
            } else {
                self.focus_commit_message = true;
            }
            return;
        }
        let Some(repo) = self.repository() else {
            return;
        };
        let Some(remote) = primary_remote(repo) else {
            if matches!(action, ShortcutAction::Push) {
                self.open_refs(menu_refs::Action::ManageRemotes, ctx);
            }
            return;
        };
        let network = match action {
            ShortcutAction::Fetch => Network::Fetch(remote.clone()),
            ShortcutAction::Pull => match pull_action(repo) {
                Some(pull) => pull,
                None => return,
            },
            ShortcutAction::Push => push_action(repo, remote),
            ShortcutAction::Commit => return,
        };
        self.submit_action(Some(Mutation::Network(network)), ctx);
    }

    pub(crate) fn show_stashes(&mut self) {
        self.advanced.go_to_stashes();
    }

    pub(crate) fn reveal_reference(&mut self, revision: &str) {
        if matches!(revision.len(), 40 | 64)
            && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            self.advanced.go_to_commit(revision.to_owned());
        }
    }

    pub(crate) fn show_change_groups(&mut self) {
        self.groups.open();
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> GitChanges {
        self.groups.poll(ctx);
        let mut changes = GitChanges::default();
        if let Some((query, cancel)) = self.current_query.as_ref().zip(self.cancellation.as_ref())
            && !self.advanced.accepts(query)
        {
            cancel.cancel();
        }
        match self.pending.as_ref().map(Receiver::try_recv) {
            Some(Ok(update)) => {
                self.pending = None;
                self.mutating = false;
                self.current_query = None;
                self.cancellation = None;
                if let Some(refresh) = update.refresh {
                    if let (Some(previous), Ok(Some(next))) = (self.repository(), &refresh.status) {
                        changes.head = previous.head != next.head;
                        let branch_changed = previous.branch != next.branch;
                        if previous.root != next.root || branch_changed {
                            self.file_selection = changes_view::FileSelection::default();
                        }
                        if update.mutation.is_none() && (changes.head || branch_changed) {
                            self.advanced.refresh();
                        }
                    }
                    let next_root = refresh
                        .status
                        .as_ref()
                        .ok()
                        .and_then(Option::as_ref)
                        .map(|repo| &repo.root);
                    if let Some(previous_root) = self.repository().map(|repo| &repo.root)
                        && Some(previous_root) != next_root
                    {
                        self.confirmation = None;
                        self.select(None);
                        self.advanced.reset_repository();
                    }
                    if let Ok(Some(repo)) = &refresh.status {
                        self.file_selection.retain(repo);
                    } else {
                        self.file_selection = changes_view::FileSelection::default();
                    }
                    if let Err(error) = &refresh.status
                        && !matches!(&self.status, Some(Err(previous)) if previous == error)
                    {
                        toast::report(ctx, error.clone());
                    }
                    self.status_revision = self.status_revision.wrapping_add(1);
                    self.status = Some(refresh.status);
                    self.file_statuses = refresh.file_statuses;
                    if self.selected == refresh.selection {
                        if let Some(Preview::Unavailable(error)) = &refresh.preview
                            && !matches!(&self.preview, Some(Preview::Unavailable(previous)) if previous == error)
                        {
                            toast::report(ctx, error.clone());
                        }
                        self.preview = refresh.preview;
                    }
                }
                if let Some(mut mutation) = update.mutation {
                    changes.worktree = mutation.disk_changed;
                    if let Some(review) = mutation.pull_review.take().filter(|review| {
                        self.repository()
                            .is_some_and(|repo| repo.root == review.root)
                    }) {
                        self.confirmation = Some(Confirmation::Pull(review));
                    }
                    if mutation.message.is_ok()
                        && update.committed.as_ref() == Some(&self.commit_message)
                    {
                        self.commit_message.clear();
                    }
                    if mutation.message.is_ok() {
                        if let Some((root, branch)) = update.push_branch {
                            let push = self.repository().and_then(|repo| {
                                let remote = primary_remote(repo)?;
                                (repo.root == root
                                    && can_update_branch(repo)
                                    && repo.branch == branch)
                                    .then(|| push_action(repo, remote))
                            });
                            if let Some(push) = push {
                                self.confirmation =
                                    Some(Confirmation::Action(Mutation::Network(push)));
                            } else {
                                mutation.message = Err(
                                    "Created commit locally. The branch or remote changed. Review the current branch before pushing."
                                        .into(),
                                );
                            }
                        }
                        if let Some(path) = update.open_project {
                            self.menu_open_project = Some(path);
                        }
                        if update.aborted {
                            self.merge_drafts.clear();
                            self.merge_editor = None;
                        }
                        if let Some(path) = update.resolved {
                            self.merge_drafts.remove(&path);
                            if self.merge_editor.as_ref() == Some(&path) {
                                self.merge_editor = None;
                            }
                        }
                        if let Some(url) = update.reviewed {
                            self.advanced.review_finished(&url);
                        } else if let Some(id) = update.dropped_stash {
                            self.advanced.stash_dropped(&id);
                        } else if update.advanced_changed {
                            self.advanced.refresh();
                        }
                    }
                    if mutation.disk_changed
                        && self.repository().is_some_and(|repo| {
                            repo.contains_kind(ChangeKind::Conflict) || repo.rebase_editing
                        })
                    {
                        changes.needs_attention = true;
                    }
                    self.publish_feedback(ctx, mutation.message);
                }
                if let Some((query, result)) = update.query {
                    self.finish_query(ctx, query, result);
                }
                if let Some(selection) = &self.selected
                    && let Some(repo) = self.repository()
                    && !repo.includes(selection)
                {
                    let replacement = [
                        ChangeKind::Conflict,
                        ChangeKind::Working,
                        ChangeKind::Staged,
                    ]
                    .into_iter()
                    .map(|kind| Selection {
                        kind,
                        path: selection.path.clone(),
                    })
                    .find(|candidate| repo.includes(candidate));
                    self.select(replacement);
                }
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.pending = None;
                self.mutating = false;
                self.cancellation = None;
                if let Some(query) = self.current_query.take() {
                    self.finish_query(ctx, query, Err("The Git background task stopped.".into()));
                } else {
                    self.publish_feedback(ctx, Err("The Git background task stopped.".into()));
                }
            }
            _ => {}
        }

        let until_refresh = self.last_refresh.map_or(Duration::ZERO, |last| {
            REFRESH_INTERVAL.saturating_sub(last.elapsed())
        });
        if self.pending.is_none()
            && (self.action.is_some()
                || self.advanced.has_request()
                || self.refresh_requested
                || until_refresh.is_zero())
        {
            self.start_refresh(ctx, until_refresh.is_zero());
        } else if self.pending.is_none() {
            ctx.request_repaint_after(until_refresh);
        }
        changes
    }

    pub(crate) fn feedback(&self) -> Option<&str> {
        self.feedback.as_deref()
    }

    fn repository(&self) -> Option<&Repository> {
        self.status.as_ref()?.as_ref().ok()?.as_ref()
    }

    fn start_refresh(&mut self, ctx: &egui::Context, refresh_due: bool) {
        let root = self.repository().map(|repo| repo.root.clone());
        let project = self.project.clone();
        let selection = self.selected.clone();
        let action = self.action.take();
        let checks = action
            .as_ref()
            .filter(|a| checks::commits(a) && self.checks.enabled())
            .map(|_| self.checks.clone());
        let allow_checks = self.allow_checks;
        self.mutating = action.is_some();
        let query = if action.is_none() {
            self.advanced.take_request()
        } else {
            None
        };
        let refresh = self.refresh_requested || refresh_due || query.is_none() || root.is_none();
        self.current_query = query.clone();
        let cancel = Cancellation::default();
        self.cancellation = (query.is_some()
            || checks.is_some()
            || matches!(
                action,
                Some(
                    Mutation::Network(_)
                        | Mutation::CommitGroup(_)
                        | Mutation::StageAll
                        | Mutation::StageSelected(_)
                        | Mutation::UnstageSelected(_)
                        | Mutation::UnstageAll
                        | Mutation::RollbackBlock { .. }
                        | Mutation::Stash(_)
                        | Mutation::Rebase(_)
                        | Mutation::Review(_)
                        | Mutation::Continue(_)
                        | Mutation::Abort(_)
                        | Mutation::SkipRebase
                        | Mutation::AmendRebase(_)
                        | Mutation::MenuRefs(_)
                        | Mutation::MenuChanges(_)
                        | Mutation::MenuHistory(_)
                        | Mutation::MenuOperation(_)
                )
            ))
        .then(|| cancel.clone());
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();

        let worker_ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("sill-git".to_owned())
            .spawn(move || {
                let (committed, push_branch) = match &action {
                    Some(Mutation::Commit(message) | Mutation::AmendRebase(message)) => {
                        (Some(message.clone()), None)
                    }
                    Some(Mutation::CommitGroup(job)) => (Some(job.message.clone()), None),
                    Some(Mutation::CommitAndPush { message, branch }) => (
                        Some(message.clone()),
                        root.clone().map(|root| (root, branch.clone())),
                    ),
                    _ => (None, None),
                };
                let resolved = match &action {
                    Some(Mutation::Resolve(path, _) | Mutation::StageResolution(path)) => {
                        Some(path.clone())
                    }
                    Some(Mutation::ResolveText(resolution)) => Some(resolution.path.clone()),
                    _ => None,
                };
                let reviewed = match &action {
                    Some(Mutation::Review(review)) => Some(review.url.clone()),
                    _ => None,
                };
                let dropped_stash = match &action {
                    Some(Mutation::Stash(Stash::Drop { id, .. })) => Some(id.clone()),
                    _ => None,
                };
                let advanced_changed = matches!(
                    action,
                    Some(
                        Mutation::Initialize
                            | Mutation::Stash(_)
                            | Mutation::Rebase(_)
                            | Mutation::Network(_)
                            | Mutation::CommitGroup(_)
                            | Mutation::Commit(_)
                            | Mutation::CommitAndPush { .. }
                            | Mutation::MenuRefs(_)
                            | Mutation::MenuChanges(_)
                            | Mutation::MenuHistory(_)
                            | Mutation::MenuOperation(_)
                    )
                );
                let open_project = match &action {
                    Some(Mutation::MenuRefs(job)) => job.open_on_success(),
                    _ => None,
                };
                let aborted = matches!(action, Some(Mutation::Abort(_) | Mutation::SkipRebase));
                let mutation = action.map(|action| {
                    if let Some(checks) = checks
                        && let Err(message) = checks.run(&project, allow_checks, &cancel)
                    {
                        return MutationResult {
                            disk_changed: true,
                            message: Err(format!("Commit stopped. {message}")),
                            pull_review: None,
                        };
                    }
                    repository::mutate(&project, root.as_deref(), action, &cancel)
                });
                let refresh = refresh.then(|| refresh_status(&project, selection));
                let query = query.map(|query| {
                    let result = match &refresh {
                        Some(StatusRefresh {
                            status: Ok(Some(repo)),
                            ..
                        }) => workflows::query(&repo.root, &query, &cancel),
                        Some(StatusRefresh {
                            status: Err(error), ..
                        }) => Err(error.clone()),
                        Some(_) => Err("The Git repository is unavailable.".into()),
                        None => root
                            .as_deref()
                            .ok_or("The Git repository is unavailable.".into())
                            .and_then(|root| workflows::query(root, &query, &cancel)),
                    };
                    (query, result)
                });
                let _ = sender.send(Update {
                    refresh,
                    mutation,
                    committed,
                    push_branch,
                    query,
                    resolved,
                    reviewed,
                    advanced_changed,
                    aborted,
                    dropped_stash,
                    open_project,
                });
                worker_ctx.request_repaint_of(viewport);
            });
        if refresh {
            self.last_refresh = Some(Instant::now());
        }
        self.refresh_requested = false;
        match worker {
            Ok(_) => self.pending = Some(receiver),
            Err(error) => {
                self.mutating = false;
                self.cancellation = None;
                let error = format!("Couldn’t start Git task. {error}");
                if let Some(query) = self.current_query.take() {
                    self.finish_query(&ctx, query, Err(error));
                } else {
                    self.publish_feedback(&ctx, Err(error));
                }
            }
        }
    }

    fn publish_feedback(&mut self, ctx: &egui::Context, result: repository::Result<String>) {
        self.finish_remote_edit(ctx, &result);
        self.feedback = match result {
            Ok(message) => Some(message),
            Err(error) => {
                toast::report(ctx, error);
                None
            }
        };
    }

    fn finish_query(
        &mut self,
        ctx: &egui::Context,
        query: Query,
        result: repository::Result<Data>,
    ) {
        if let Err(error) = &result
            && self.repository().is_some()
            && self.advanced.accepts(&query)
        {
            toast::report(ctx, error.clone());
        }
        self.advanced.finish(query, result);
    }

    pub(crate) fn show_toasts(&mut self, ctx: &egui::Context, status_visible: bool) {
        self.toasts
            .show(ctx, if status_visible { 42.0 } else { 12.0 });
    }

    fn select(&mut self, selection: Option<Selection>) {
        if self.selected != selection {
            self.review_change &= selection.is_some();
            self.selected = selection;
            self.preview = None;
            self.conflict_view = ConflictView::Current;
            self.refresh();
        }
    }

    pub(crate) fn branch_widget(&mut self, ui: &mut egui::Ui, label: &str, dirty: bool) {
        let available = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let Some(Ok(Some(repo))) = &self.status else {
            return;
        };
        let mut action = None;
        let mut dialog = None;
        let response = ui.add(
            icons::button(Icon::Git, label.to_owned())
                .style(|button| button.frame_when_inactive(false).truncate()),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                response.enabled(),
                format!("Git Branch: {}", repo.branch),
            )
        });
        let response = response.on_hover_text(&repo.branch);
        theme::menu(&response).show(|ui| {
            ui.set_min_width(245.0);
            branch_actions(
                ui,
                repo,
                &mut self.branch_filter,
                available,
                dirty,
                &mut action,
                &mut dialog,
            );
            ui.separator();
            if remote_toolbar(ui, repo, available, available && !dirty, &mut action) {
                dialog = Some(menu_refs::Action::ManageRemotes);
            }
        });
        if let Some(dialog) = dialog {
            self.open_refs(dialog, ui.ctx());
        }
        self.submit_action(action, ui.ctx());
    }

    pub(crate) fn feedback_ui(&mut self, ui: &mut egui::Ui, tool_window: bool) {
        if !tool_window && !self.mutating && self.feedback.is_none() {
            return;
        }
        ui.horizontal(|ui| self.feedback_controls(ui, tool_window));
    }

    fn feedback_controls(&mut self, ui: &mut egui::Ui, tool_window: bool) {
        if tool_window && icons::toolbar(ui, true, Icon::Refresh, "Refresh").clicked() {
            self.refresh_views();
        }
        if self.mutating {
            ui.spinner();
        }
        if let Some(cancel) = &self.cancellation
            && (tool_window || self.mutating)
            && icons::toolbar(ui, true, Icon::Stop, "Cancel task").clicked()
        {
            cancel.cancel();
        }
        if let Some(message) = &self.feedback {
            if icons::toolbar(ui, true, Icon::Close, "Dismiss Git message").clicked() {
                self.feedback = None;
            } else {
                let response = ui
                    .add(egui::Label::new(RichText::new(message).weak()).truncate())
                    .on_hover_text(message);
                theme::context_menu(&response).show(|ui| {
                    if ui
                        .add(icons::button(Icon::Copy, "Copy Git Message"))
                        .clicked()
                    {
                        ui.ctx().copy_text(message.clone());
                        ui.close();
                    }
                });
            }
        }
    }

    fn repository_placeholder(&self, ui: &mut egui::Ui, available: bool) -> Option<Mutation> {
        match &self.status {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking project for a Git repository…");
                });
            }
            Some(Err(_)) => {
                ui.weak("Git repository unavailable.");
            }
            Some(Ok(None)) => {
                ui.label("This project has no Git repository.");
                if ui
                    .add_enabled(available, icons::button(Icon::Git, "Initialize Git"))
                    .clicked()
                {
                    return Some(Mutation::Initialize);
                }
            }
            Some(Ok(Some(_))) => (),
        }
        None
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, dirty: bool, active_file: Option<&Path>) {
        let available = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let mut action = None;
        let mut manage = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(Ok(Some(repo))) = &self.status {
                self.advanced.tabs(ui, active_file);
                ui.separator();
                if let Some(remote) = primary_remote(repo) {
                    if icons::toolbar(ui, available, Icon::Fetch, "Fetch").clicked() {
                        action = Some(Mutation::Network(Network::Fetch(remote.clone())));
                    }
                    if icons::toolbar(
                        ui,
                        available
                            && !dirty
                            && can_update_branch(repo)
                            && repo.push_target.is_some(),
                        Icon::Pull,
                        "Pull",
                    )
                    .on_disabled_hover_text("Save files and configure an upstream branch to pull.")
                    .clicked()
                    {
                        action = pull_action(repo).map(Mutation::Network);
                    }
                    if icons::toolbar(
                        ui,
                        available && can_update_branch(repo),
                        Icon::Push,
                        "Push…",
                    )
                    .clicked()
                    {
                        action = Some(Mutation::Network(push_action(repo, remote)));
                    }
                }
                manage = remote_toolbar(ui, repo, available, available && !dirty, &mut action);
            }
            self.feedback_controls(ui, true);
        });
        if manage {
            self.open_refs(menu_refs::Action::ManageRemotes, ui.ctx());
        }
        self.submit_action(action, ui.ctx());
        let available = available && self.action.is_none() && self.confirmation.is_none();
        let action = if let Some(Ok(Some(repo))) = &self.status {
            self.advanced.show(ui, repo, available, dirty)
        } else {
            self.repository_placeholder(ui, available)
        };
        self.submit_action(action, ui.ctx());
        match self.advanced.take_log_action() {
            Some(LogAction::Checkout(branch)) => self.checkout_log_branch(branch, ui.ctx()),
            Some(LogAction::NewRef(action, revision)) => {
                self.open_ref_from(action, revision, ui.ctx())
            }
            Some(LogAction::Integrate(strategy, reference)) => {
                self.open_integration(strategy, false, reference, ui.ctx())
            }
            Some(LogAction::FileHistory(path)) => self.open_history(
                menu_history::Action::FileHistory,
                Some(&path),
                None,
                ui.ctx(),
            ),
            None => (),
        }
    }

    pub(crate) fn commit_ui(
        &mut self,
        ui: &mut egui::Ui,
        dirty: bool,
        inline_review: bool,
    ) -> Option<PathBuf> {
        self.feedback_ui(ui, true);
        if inline_review {
            let mut open = None;
            split(ui, |list, detail| {
                open = self.commit_contents(list, dirty);
                if open.is_none() && self.has_change_review() {
                    open = self.change_review_ui(detail, dirty, false);
                }
            });
            open
        } else {
            self.commit_contents(ui, dirty)
        }
    }

    fn commit_contents(&mut self, ui: &mut egui::Ui, dirty: bool) -> Option<PathBuf> {
        let available = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let Some(Ok(Some(repo))) = &self.status else {
            let action = self.repository_placeholder(ui, available);
            self.submit_action(action, ui.ctx());
            return None;
        };
        let mut action = None;
        let mut review = self.review_change;
        if let Some(operation) = repo.operation {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("{} in progress", operation.label()),
            );
        }
        let saved = !dirty && !self.has_merge_drafts();
        ui.horizontal_wrapped(|ui| {
            action = self.file_selection.toolbar(ui, repo, available, saved);
            if icons::toolbar(ui, self.selected.is_some(), Icon::Diff, "Show Diff").clicked() {
                review = true;
            }
            if self.merge_drafts.values().any(|draft| draft.dirty) {
                merge_drafts_menu(ui, &mut self.merge_drafts);
            }
            if let Some(group) = self
                .groups
                .ui(ui, repo, available && saved, &self.commit_message)
            {
                action = Some(group);
            }
        });
        ui.separator();
        let files = ui
            .with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                commit_toolbar(
                    ui,
                    repo,
                    &mut self.commit_message,
                    std::mem::take(&mut self.focus_commit_message),
                    available,
                    dirty,
                    &mut action,
                );
                ui.separator();
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("git-files")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.file_selection.show(
                                ui,
                                repo,
                                self.selected.as_ref(),
                                available,
                                |path| {
                                    dirty
                                        || self
                                            .merge_drafts
                                            .get(path)
                                            .is_some_and(|draft| draft.dirty)
                                },
                            )
                        })
                        .inner
                })
                .inner
            })
            .inner;
        action = files.action.or(action);
        if let Some(path) = &files.rollback {
            self.open_file_rollback(path, dirty, ui.ctx());
        }
        self.select(files.selection);
        self.review_change = self.selected.is_some() && (review || files.review);
        self.submit_action(action, ui.ctx());
        files.open
    }

    pub(crate) fn change_review_ui(
        &mut self,
        ui: &mut egui::Ui,
        dirty: bool,
        show_close: bool,
    ) -> Option<PathBuf> {
        let (Some(Ok(Some(repo))), Some(selection)) = (&self.status, &self.selected) else {
            return None;
        };
        let available = !self.mutating && self.action.is_none() && self.confirmation.is_none();
        let has_draft = self
            .merge_drafts
            .get(&selection.path)
            .is_some_and(|draft| draft.dirty);
        let mut action = None;
        let rollback_available =
            repo.head.is_some() && repo.operation.is_none() && available && !dirty && !has_draft;
        let (close, rollback) = ui
            .horizontal_wrapped(|ui| {
                let close =
                    show_close && icons::toolbar(ui, true, Icon::Close, "Close Diff").clicked();
                let rollback = selection.kind != ChangeKind::Conflict
                    && repo.entries.iter().any(|entry| {
                        entry.path == selection.path && entry.status(ChangeKind::Working) != b'?'
                    })
                    && ui
                        .add_enabled(
                            rollback_available,
                            icons::action_button(Icon::Undo, "Roll Back File…"),
                        )
                        .on_disabled_hover_text(
                            "Save pending edits and finish the Git operation before rolling back.",
                        )
                        .clicked();
                (close, rollback)
            })
            .inner;
        if close {
            self.close_change_review();
            return None;
        }
        if rollback {
            let path = selection.path.clone();
            self.open_file_rollback(&path, dirty, ui.ctx());
            return None;
        }
        let open = detail_toolbar(
            ui,
            repo,
            selection,
            self.preview.as_ref(),
            available,
            dirty || has_draft,
            &mut action,
        );
        if let Some(Preview::Conflict(_)) = &self.preview
            && ui
                .add_enabled(
                    available,
                    icons::button(Icon::Merge, "Open merge editor…").style(egui::Button::small),
                )
                .clicked()
        {
            self.merge_editor = Some(selection.path.clone());
        }
        preview_frame(ui.ctx()).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            match &self.preview {
                Some(Preview::Conflict(conflict)) => {
                    conflict_preview(ui, selection, conflict, &mut self.conflict_view);
                }
                Some(Preview::Diff(diff)) => {
                    let stage_enabled = available
                        && ((!dirty && !has_draft) || selection.kind == ChangeKind::Staged);
                    if diff.hunks.is_empty() {
                        diff.patch.ui(ui, selection);
                    } else {
                        let head = repo.head.as_deref().filter(|_| rollback_available);
                        let actions = |ui: &mut egui::Ui, index| {
                            if let Some(hunk) = diff.hunks.get(index)
                                && let Some(block_action) =
                                    block_actions(ui, selection, hunk, stage_enabled, head)
                            {
                                action = Some(block_action);
                            }
                        };
                        diff.patch.ui_with_blocks(ui, selection, Some(actions));
                    }
                }
                Some(Preview::Unavailable(_)) => {
                    ui.weak("Diff unavailable.");
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(12.0));
                        crate::theme::tool_notice(ui, "Loading changes…", true);
                    });
                }
            }
        });
        self.submit_action(action, ui.ctx());
        open
    }

    fn submit_action(&mut self, action: Option<Mutation>, ctx: &egui::Context) {
        if let Some(action) = action {
            if confirmation_text(&action).is_some() {
                self.confirmation = Some(Confirmation::Action(action));
            } else {
                self.action = Some(action);
            }
            self.feedback = None;
            ctx.request_repaint();
        }
    }

    pub(super) fn review_dialogs(&mut self, ctx: &egui::Context, dirty: bool) {
        self.hosting_dialog(ctx);
        let available = !self.mutating && self.action.is_none();
        if let Some(path) = &self.merge_editor {
            let mut action = None;
            let keep_open = if self
                .selected
                .as_ref()
                .is_some_and(|selection| &selection.path == path)
                && let Some(Preview::Conflict(conflict)) = &self.preview
            {
                merge_editor_ui(
                    ctx,
                    path,
                    conflict,
                    &mut self.merge_drafts,
                    available && !dirty,
                    &mut action,
                )
            } else {
                false
            };
            if !keep_open {
                self.merge_editor = None;
            }
            self.submit_action(action, ctx);
        }
        if let Some(Confirmation::Pull(review)) = &self.confirmation {
            let mut choice = None;
            let mut cancel = false;
            let enabled = available && !dirty && !self.has_merge_drafts();
            let response = dialog::show(ctx, egui::Id::new("git-divergent-pull"), 490.0, |ui| {
                dialog::heading(ui, "Branches have diverged");
                ui.label(format!(
                    "{} and {} have different commits.",
                    review.branch,
                    review.upstream()
                ));
                ui.weak(format!(
                    "{} local · {} incoming",
                    review.local_count, review.incoming_count
                ));
                ui.label("Merge brings in the upstream commits with a merge commit. Rebase replays your local commits on top of the upstream.");
                if dirty {
                    ui.weak("Save editor changes before merging or rebasing.");
                }
                dialog::footer(ui, |ui| {
                    cancel = theme::primary_action_widget(
                        ui,
                        true,
                        icons::action_button(Icon::Close, "Cancel"),
                    )
                    .clicked();
                    if ui
                        .add_enabled(enabled, icons::button(Icon::Merge, "Merge into Current"))
                        .clicked()
                    {
                        choice = Some(PullStrategy::Merge);
                    }
                    if ui
                        .add_enabled(enabled, icons::button(Icon::Rebase, "Rebase onto Upstream"))
                        .clicked()
                    {
                        choice = Some(PullStrategy::Rebase);
                    }
                });
            });
            if let Some(strategy) = choice {
                self.action = Some(Mutation::Network(Network::IntegratePull(
                    review.clone(),
                    strategy,
                )));
                self.confirmation = None;
            } else if cancel || response.should_close() {
                self.confirmation = None;
                self.feedback = None;
            }
        } else if let Some(Confirmation::Action(action)) = self.confirmation.as_ref()
            && let Some((title, message, confirm)) = confirmation_text(action)
        {
            let mut accept = false;
            let mut cancel = false;
            let still_enabled = available
                && (!dirty
                    || matches!(
                        action,
                        Mutation::Review(_)
                            | Mutation::Network(Network::Push { .. })
                            | Mutation::Stash(Stash::Drop { .. })
                    ));
            let icon = match action {
                Mutation::Network(Network::Push { .. }) => Icon::Push,
                Mutation::RollbackBlock { .. } => Icon::Undo,
                Mutation::Abort(_) => Icon::Stop,
                Mutation::SkipRebase => Icon::Forward,
                Mutation::Rebase(_) => Icon::Rebase,
                Mutation::Stash(Stash::Drop { .. }) => Icon::Trash,
                _ => Icon::Commit,
            };
            let response = dialog::show(ctx, egui::Id::new("git-confirm-action"), 475.0, |ui| {
                dialog::heading(ui, title);
                ui.label(message);
                dialog::footer(ui, |ui| {
                    cancel = theme::primary_action_widget(
                        ui,
                        true,
                        icons::action_button(Icon::Close, "Cancel"),
                    )
                    .clicked();
                    accept = ui
                        .add_enabled(still_enabled, icons::action_button(icon, confirm))
                        .clicked();
                });
            });
            if accept {
                if let Some(Confirmation::Action(action)) = self.confirmation.take() {
                    self.action = Some(action);
                }
            } else if cancel || response.should_close() {
                self.confirmation = None;
            }
        }
        if self.refresh_requested || self.advanced.has_request() || self.action.is_some() {
            ctx.request_repaint();
        }
    }
}

impl Drop for GitPanel {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancellation {
            cancel.cancel();
        }
    }
}

fn refresh_status(project: &Path, selection: Option<Selection>) -> StatusRefresh {
    let status = repository::snapshot(project);
    let file_statuses = status
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .into_iter()
        .flat_map(|repo| &repo.entries)
        .map(|entry| {
            let code = if entry.includes(ChangeKind::Conflict) {
                b'U'
            } else if entry.status(ChangeKind::Staged) == b'A' {
                b'A'
            } else if entry.includes(ChangeKind::Working) {
                entry.status(ChangeKind::Working)
            } else {
                entry.status(ChangeKind::Staged)
            };
            (entry.path.clone(), code)
        })
        .collect();
    let preview = match (&status, &selection) {
        (Ok(Some(repo)), Some(selection)) if repo.includes(selection) => {
            Some(repository::preview(repo, selection))
        }
        _ => None,
    };
    StatusRefresh {
        status,
        file_statuses,
        selection,
        preview,
    }
}

fn confirmation_text(action: &Mutation) -> Option<(&'static str, String, &'static str)> {
    match action {
        Mutation::Network(Network::Push {
            remote,
            branch,
            target,
            ..
        }) => Some((
            "Push branch?",
            format!(
                "Push {branch} to {remote}/{}.",
                target.trim_start_matches("refs/heads/")
            ),
            "Push",
        )),
        Mutation::RollbackBlock { selection, hunk, .. } => Some((
            "Roll back this block?",
            format!(
                "Restore {} ({}) {}. Sill saves a backup patch before applying the rollback.",
                selection.path.display(),
                hunk.title,
                if selection.kind == ChangeKind::Staged {
                    "to the last commit in the working tree and index"
                } else {
                    "from the Git index"
                },
            ),
            "Roll Back Block",
        )),
        Mutation::Abort(operation) => Some((
            "Abort Git operation?",
            format!(
                "Abort {}, discard merge drafts, and let Git restore the worktree to its pre-operation state.",
                operation.label().to_lowercase()
            ),
            "Abort operation",
        )),
        Mutation::SkipRebase => Some((
            "Skip this commit?",
            "Continue rebasing without the current commit and discard its in-progress conflict resolutions.".into(),
            "Skip commit",
        )),
        Mutation::Rebase(plan) => Some((
            "Start interactive rebase?",
            format!(
                "Apply this plan to {} commits on the current branch. Changed commits will have new IDs.",
                plan.commits.len()
            ),
            "Start rebase",
        )),
        Mutation::Review(review) => Some((
            "Submit GitHub review?",
            format!("Submit “{}” with {} inline comments to {}.", review.kind.label(),review.comments.len(), review.url),
            "Submit review",
        )),
        Mutation::Stash(Stash::Drop { selector, id }) => Some((
            "Drop saved stash?",
            format!("Remove {selector} ({}) from the stash list.", &id[..id.len().min(9)]),
            "Drop stash",
        )),
        _ => None,
    }
}

fn remote_toolbar(
    ui: &mut egui::Ui,
    repo: &Repository,
    available: bool,
    can_change_disk: bool,
    action: &mut Option<Mutation>,
) -> bool {
    let mut manage = false;
    let remote_button = ui.add(
        icons::button(Icon::Configure, "Remote").style(|button| button.frame_when_inactive(false)),
    );
    theme::menu(&remote_button).show(|ui| {
        let label = if repo.remotes.is_empty() {
            "Add Remote…"
        } else {
            "Manage Remotes…"
        };
        if ui
            .add_enabled(available, icons::button(Icon::Configure, label))
            .clicked()
        {
            manage = true;
            ui.close();
        }
        let Some(remote) = primary_remote(repo) else {
            return;
        };
        ui.label(RichText::new(remote).strong());
        if ui
            .add_enabled(available, icons::button(Icon::Fetch, "Fetch"))
            .clicked()
        {
            *action = Some(Mutation::Network(Network::Fetch(remote.clone())));
            ui.close();
        }
        if repo.remotes.len() > 1 {
            icons::submenu(ui, Icon::Fetch, "Fetch another remote", |ui| {
                for other in repo.remotes.iter().filter(|other| other != &remote) {
                    if ui
                        .add_enabled(available, icons::button(Icon::Fetch, other))
                        .clicked()
                    {
                        *action = Some(Mutation::Network(Network::Fetch(other.clone())));
                        ui.close();
                    }
                }
            });
        }
        let current_branch = can_update_branch(repo);
        if ui
            .add_enabled(
                can_change_disk && current_branch && repo.push_target.is_some(),
                icons::button(Icon::Pull, "Pull"),
            )
            .on_disabled_hover_text("Save files and configure an upstream branch to pull.")
            .clicked()
            && let Some(pull) = pull_action(repo)
        {
            *action = Some(Mutation::Network(pull));
            ui.close();
        }
        if ui
            .add_enabled(
                available && current_branch,
                icons::button(Icon::Push, "Push…"),
            )
            .clicked()
        {
            *action = Some(Mutation::Network(push_action(repo, remote)));
            ui.close();
        }
    });
    manage
}

fn primary_remote(repo: &Repository) -> Option<&String> {
    repo.upstream.as_ref().or_else(|| {
        repo.remotes
            .iter()
            .find(|remote| *remote == "origin")
            .or_else(|| repo.remotes.first())
    })
}

fn can_update_branch(repo: &Repository) -> bool {
    !repo.detached && repo.operation.is_none() && repo.head.is_some()
}

fn pull_action(repo: &Repository) -> Option<Network> {
    Some(Network::Pull {
        remote: repo.upstream.clone()?,
        branch: repo.branch.clone(),
        target: repo.push_target.clone()?,
    })
}

fn push_action(repo: &Repository, remote: &str) -> Network {
    Network::Push {
        remote: remote.into(),
        branch: repo.branch.clone(),
        target: repo
            .push_target
            .clone()
            .unwrap_or_else(|| format!("refs/heads/{}", repo.branch)),
        set_upstream: repo.push_target.is_none(),
    }
}

fn block_actions(
    ui: &mut egui::Ui,
    selection: &Selection,
    hunk: &repository::Hunk,
    stage_enabled: bool,
    head: Option<&str>,
) -> Option<Mutation> {
    let (label, icon) = if selection.kind == ChangeKind::Staged {
        ("Unstage Block", Icon::Minus)
    } else {
        ("Stage Block", Icon::Plus)
    };
    let stage = ui
        .add_enabled(
            stage_enabled,
            icons::button(icon, label).style(egui::Button::small),
        )
        .on_disabled_hover_text("Save editor changes and wait for Git to finish.")
        .clicked();
    let rollback = ui
        .add_enabled(
            head.is_some(),
            icons::button(Icon::Undo, "Roll Back Block…").style(egui::Button::small),
        )
        .on_disabled_hover_text(
            "Save pending edits and finish any Git operation before rolling back.",
        )
        .clicked();
    if stage {
        Some(Mutation::Patch(selection.clone(), hunk.clone()))
    } else {
        let head = head.filter(|_| rollback)?;
        Some(Mutation::RollbackBlock {
            selection: selection.clone(),
            hunk: hunk.clone(),
            head: head.to_owned(),
        })
    }
}

fn merge_editor_ui(
    ctx: &egui::Context,
    path: &Path,
    conflict: &Conflict,
    drafts: &mut HashMap<PathBuf, MergeDraft>,
    can_change_disk: bool,
    action: &mut Option<Mutation>,
) -> bool {
    let mut open = true;
    let mut discard = false;
    if !drafts.contains_key(path)
        && drafts.len() < 32
        && let Some(original) = &conflict.working
    {
        drafts.insert(
            path.to_path_buf(),
            MergeDraft {
                original: original.clone(),
                text: original.clone(),
                stages: conflict.stages.clone(),
                blocks: merge::blocks(original),
                dirty: false,
            },
        );
    }
    egui::Window::new(format!("Merge {}", path.display()))
        .id(egui::Id::new(("git-merge-editor", path)))
        .open(&mut open)
        .default_width(850.0)
        .frame(dialog::frame(ctx))
        .vscroll(true)
        .show(ctx, |ui| {
            dialog::spacing(ui);
            let Some(draft) = drafts.get_mut(path) else {
                ui.weak("Use a whole-file resolution for binary, deleted, or large files. Close existing merge drafts before opening more.");
                return;
            };
            let stale = Some(draft.original.as_str()) != conflict.working.as_deref() || draft.stages != conflict.stages;
            let result_saved = stale && Some(draft.text.as_str()) == conflict.working.as_deref() && draft.stages == conflict.stages;
            if result_saved {
                ui.weak("The merge result is saved. Stage it to finish.");
            } else if stale {
                ui.colored_label(ui.visuals().warn_fg_color, "The file or Git conflict changed on disk. Discard this draft to reload the latest version.");
            }
            ui.horizontal_wrapped(|ui| {
                let label = if result_saved { "Stage saved result" } else { "Save and stage result" };
                if theme::primary_action_widget(ui, can_change_disk && (!stale || result_saved) && draft.blocks.is_empty(), icons::action_button(Icon::Save, label))
                    .on_disabled_hover_text("Resolve every block and save any open editor files first.")
                    .clicked()
                {
                    *action = Some(Mutation::ResolveText(Box::new(merge::Resolution {
                        path: path.into(),
                        stages: draft.stages.clone(),
                        original: if result_saved { draft.text.clone() } else { draft.original.clone() },
                        result: draft.text.clone(),
                    })));
                }
                discard = ui.add_enabled(can_change_disk, icons::button(Icon::Trash, "Discard merge draft")).clicked();
                ui.weak(format!("{} unresolved blocks", draft.blocks.len()));
            });
            ui.collapsing("Show common base", |ui| {
                merge_source(ui, ("base", path), conflict.base.as_deref());
            });
            if !draft.blocks.is_empty() {
                egui::ScrollArea::vertical().id_salt(("git-merge-blocks", path)).max_height(110.0).show(ui, |ui| {
                    let mut picked = None;
                    for (index, block) in draft.blocks.iter().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(format!("Conflict {}", index + 1));
                                if ui.add_enabled(can_change_disk, icons::button(Icon::Back, "Accept current").style(egui::Button::small))
                                    .on_hover_text(&draft.text[block.current.clone()]).clicked()
                                {
                                    picked = Some((index, Side::Current));
                                }
                                if ui.add_enabled(can_change_disk, icons::button(Icon::Forward, "Accept incoming").style(egui::Button::small))
                                    .on_hover_text(&draft.text[block.incoming.clone()]).clicked()
                                {
                                    picked = Some((index, Side::Incoming));
                                }
                            });
                        });
                    }
                    if let Some((index, side)) = picked {
                        merge::accept(&mut draft.text, draft.blocks[index].clone(), side);
                        draft.update();
                    }
                });
            }
            ui.columns(3, |columns| {
                columns[0].strong("Current");
                merge_source(&mut columns[0], ("current", path), conflict.current.as_deref());
                columns[1].strong("Merge result");
                egui::ScrollArea::vertical().max_height(270.0).id_salt(("result", path)).show(&mut columns[1], |ui| {
                    if ui.add_enabled(
                        can_change_disk,
                        theme::text_area(&mut draft.text)
                            .id_salt(("git-merge-result", path))
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY).desired_rows(12).char_limit(2 * 1024 * 1024),
                    ).changed() {
                        draft.update();
                    }
                });
                columns[2].strong("Incoming");
                merge_source(&mut columns[2], ("incoming", path), conflict.incoming.as_deref());
            });
        });
    if discard || !open && drafts.get(path).is_some_and(|draft| !draft.dirty) {
        drafts.remove(path);
    }
    open
}

fn merge_source(ui: &mut egui::Ui, id: impl std::hash::Hash, source: Option<&str>) {
    if let Some(source) = source {
        ui.allocate_ui(egui::vec2(ui.available_width(), 170.0), |ui| {
            code_preview(ui, id, source);
        });
    } else {
        ui.weak("File absent.");
    }
}

fn merge_drafts_menu(ui: &mut egui::Ui, drafts: &mut HashMap<PathBuf, MergeDraft>) {
    let mut discard = None;
    let response = ui.add(icons::button(Icon::Merge, "Merge drafts"));
    theme::menu(&response).show(|ui| {
        let mut entries: Vec<_> = drafts.iter().filter(|(_, draft)| draft.dirty).collect();
        entries.sort_by_key(|(path, _)| *path);
        for (path, draft) in entries {
            icons::submenu(ui, Icon::File, &path.display().to_string(), |ui| {
                if ui.add(icons::button(Icon::Copy, "Copy draft")).clicked() {
                    ui.ctx().copy_text(draft.text.clone());
                    ui.close();
                }
                if ui
                    .add(icons::button(Icon::Trash, "Discard draft"))
                    .clicked()
                {
                    discard = Some(path.clone());
                    ui.close();
                }
            });
        }
    });
    if let Some(path) = discard {
        drafts.remove(&path);
    }
}

fn branch_actions(
    ui: &mut egui::Ui,
    repo: &Repository,
    filter: &mut String,
    available: bool,
    dirty: bool,
    action: &mut Option<Mutation>,
    dialog: &mut Option<menu_refs::Action>,
) {
    if ui
        .add_enabled(
            available && repo.operation.is_none(),
            icons::button(Icon::Plus, "New Branch…"),
        )
        .clicked()
    {
        *dialog = Some(menu_refs::Action::NewBranch);
        ui.close();
    }
    if ui
        .add(icons::button(Icon::Git, "Manage Branches…"))
        .clicked()
    {
        *dialog = Some(menu_refs::Action::Branches);
        ui.close();
    }
    ui.separator();
    ui.add(
        theme::text_field(filter)
            .hint_text("Find local branch")
            .desired_width(210.0),
    );
    let filter = filter.trim().to_lowercase();
    egui::ScrollArea::vertical()
        .id_salt("git-local-branches")
        .max_height(190.0)
        .show(ui, |ui| {
            for branch in repo
                .branches
                .iter()
                .filter(|name| name.to_lowercase().contains(&filter))
            {
                if !repo.detached && branch == &repo.branch {
                    ui.add(
                        icons::button(Icon::Git, RichText::new(branch).strong())
                            .style(|button| button.selected(true).sense(egui::Sense::hover())),
                    )
                    .on_hover_text("Current branch");
                } else {
                    icons::submenu(ui, Icon::Git, branch, |ui| {
                        let ready = available && !dirty && repo.operation.is_none();
                        if ui
                            .add_enabled(ready, icons::button(Icon::Forward, "Switch Branch"))
                            .clicked()
                        {
                            *action = Some(Mutation::Switch(branch.clone()));
                        }
                        if ui
                            .add_enabled(
                                ready && !repo.detached,
                                icons::button(Icon::Merge, "Merge into Current…"),
                            )
                            .clicked()
                        {
                            *action = Some(Mutation::Merge(branch.clone()));
                        }
                    });
                }
            }
        });
    if action.is_some() {
        ui.close();
    }
}

fn commit_button(ui: &mut egui::Ui, enabled: bool, message: &str) -> Option<Mutation> {
    theme::primary_action_widget(
        ui,
        enabled && !message.trim().is_empty(),
        icons::action_button(Icon::Commit, "Commit Staged"),
    )
    .on_disabled_hover_text("Stage files and enter a commit message.")
    .clicked()
    .then(|| Mutation::Commit(message.to_owned()))
}

fn commit_push_button(
    ui: &mut egui::Ui,
    repo: Option<&Repository>,
    enabled: bool,
    message: &str,
) -> Option<Mutation> {
    let branch = repo
        .filter(|repo| !repo.detached && primary_remote(repo).is_some())
        .map(|repo| &repo.branch);
    let clicked = ui
        .add_enabled(
            enabled && branch.is_some() && !message.trim().is_empty(),
            icons::action_button(Icon::Push, "Commit and Push…"),
        )
        .on_hover_text("Create a local commit and review the push destination.")
        .on_disabled_hover_text(
            "Stage files, enter a commit message, and configure a Git remote for the branch.",
        )
        .clicked();
    let branch = branch.filter(|_| clicked)?;
    Some(Mutation::CommitAndPush {
        message: message.to_owned(),
        branch: branch.clone(),
    })
}

fn commit_toolbar(
    ui: &mut egui::Ui,
    repo: &Repository,
    message: &mut String,
    focus_message: bool,
    available: bool,
    dirty: bool,
    action: &mut Option<Mutation>,
) {
    let operation = repo.operation;
    let has_conflicts = repo.contains_kind(ChangeKind::Conflict);
    let has_staged = repo.contains_kind(ChangeKind::Staged);
    if operation.is_none() || operation == Some(Operation::Merge) {
        let enabled =
            available && !has_conflicts && (has_staged || operation == Some(Operation::Merge));
        let requested = if ui.available_width() >= 270.0 {
            ui.horizontal(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let commit = commit_button(ui, enabled, message);
                let push = commit_push_button(ui, Some(repo), enabled, message);
                commit.or(push)
            })
            .inner
        } else {
            let push = commit_push_button(ui, Some(repo), enabled, message);
            commit_button(ui, enabled, message).or(push)
        };
        if requested.is_some() {
            *action = requested;
        }
        let max_height = (ui.available_height() - 42.0).clamp(24.0, 66.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), max_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let input = egui::ScrollArea::vertical()
                    .id_salt("git-commit-message")
                    .max_height(max_height)
                    .show(ui, |ui| {
                        ui.add(
                            theme::text_area(message)
                                .desired_width(f32::INFINITY)
                                .desired_rows(if max_height < 50.0 { 1 } else { 3 })
                                .hint_text("Commit message"),
                        )
                    })
                    .inner;
                if focus_message {
                    input.request_focus();
                }
            },
        );
    }
    if repo.rebase_editing && !has_conflicts {
        if ui
            .add_enabled(
                available && !dirty && (has_staged || !message.trim().is_empty()),
                icons::button(Icon::Edit, "Amend paused commit"),
            )
            .clicked()
        {
            *action = Some(Mutation::AmendRebase(message.clone()));
        }
        ui.add(
            theme::text_field(message)
                .hint_text("New commit message (optional)")
                .desired_width(ui.available_width()),
        );
    }
    if let Some(operation) = operation {
        ui.horizontal_wrapped(|ui| {
            let enabled = available && !dirty && !has_conflicts;
            if ui
                .add_enabled(
                    enabled,
                    icons::button(
                        Icon::Forward,
                        format!("Continue {}", operation.label().to_lowercase()),
                    ),
                )
                .on_disabled_hover_text("Save and stage all conflict resolutions first.")
                .clicked()
            {
                *action = Some(Mutation::Continue(operation));
            }
            if ui
                .add_enabled(available && !dirty, icons::button(Icon::Stop, "Abort…"))
                .clicked()
            {
                *action = Some(Mutation::Abort(operation));
            }
            if operation == Operation::Rebase
                && has_conflicts
                && ui
                    .add_enabled(
                        available && !dirty,
                        icons::button(Icon::Forward, "Skip commit…"),
                    )
                    .clicked()
            {
                *action = Some(Mutation::SkipRebase);
            }
        });
    }
}

fn status_description(code: u8, colors: theme::UiPalette) -> (&'static str, egui::Color32) {
    match code {
        b'D' => ("Deleted", colors.error),
        b'U' => ("Conflicted", colors.error),
        b'A' => ("Added", colors.success),
        b'?' => ("Untracked", colors.success),
        b'R' => ("Renamed", colors.warning),
        b'C' => ("Copied", colors.warning),
        _ => ("Modified", colors.warning),
    }
}

fn context_menu(response: &egui::Response, contents: impl FnOnce(&mut egui::Ui)) {
    if response.clicked() || response.secondary_clicked() {
        response.request_focus();
    }
    let keyboard = response.has_focus()
        && response
            .ctx
            .input_mut(|input| input.consume_key(egui::Modifiers::ALT, egui::Key::Enter));
    let mut popup = theme::context_menu(response).anchor(response);
    if keyboard {
        popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
    }
    popup.show(contents);
}

fn context_item(ui: &mut egui::Ui, enabled: bool, icon: Icon, label: &str) -> bool {
    let clicked = ui
        .add_enabled(enabled, icons::button(icon, label))
        .clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn detail_toolbar(
    ui: &mut egui::Ui,
    repo: &Repository,
    selection: &Selection,
    preview: Option<&Preview>,
    available: bool,
    dirty: bool,
    action: &mut Option<Mutation>,
) -> Option<PathBuf> {
    let path = repo.root.join(&selection.path);
    let mut open = None;
    ui.add(
        egui::Label::new(RichText::new(selection.path.display().to_string()).strong()).truncate(),
    )
    .on_hover_text(selection.path.display().to_string());
    ui.horizontal_wrapped(|ui| {
        open = open_file_button(ui, &path);
        if selection.kind == ChangeKind::Conflict
            && let Some(Preview::Conflict(conflict)) = preview
        {
            for (side, label, content) in [
                (Side::Current, "Use current", &conflict.current),
                (Side::Incoming, "Use incoming", &conflict.incoming),
            ] {
                let label = if content.is_none() {
                    format!("{label} deletion")
                } else {
                    label.to_owned()
                };
                if ui
                    .add_enabled(
                        available && !dirty,
                        icons::button(
                            if side == Side::Current {
                                Icon::Back
                            } else {
                                Icon::Forward
                            },
                            label,
                        )
                        .style(egui::Button::small),
                    )
                    .on_hover_text("Replace the working file with this version and stage it.")
                    .on_disabled_hover_text("Save editor changes before resolving this conflict.")
                    .clicked()
                {
                    *action = Some(Mutation::Resolve(selection.path.clone(), side));
                }
            }
        }
        if let Some(mutation) = stage_button(ui, selection, available, dirty) {
            *action = Some(mutation);
        }
    });
    open
}

fn open_file_button(ui: &mut egui::Ui, path: &std::path::Path) -> Option<PathBuf> {
    let can_open = path.is_file() && path.canonicalize().is_ok_and(|actual| actual == path);
    ui.add_enabled(
        can_open,
        icons::button(Icon::File, "Open file").style(egui::Button::small),
    )
    .clicked()
    .then(|| path.to_path_buf())
}

fn stage_button(
    ui: &mut egui::Ui,
    selection: &Selection,
    available: bool,
    dirty: bool,
) -> Option<Mutation> {
    let path = &selection.path;
    match selection.kind {
        ChangeKind::Working => ui
            .add_enabled(
                available && !dirty,
                icons::button(Icon::Plus, "Stage").style(egui::Button::small),
            )
            .on_disabled_hover_text("Save editor changes before staging.")
            .clicked()
            .then(|| Mutation::Stage(path.clone())),
        ChangeKind::Staged => ui
            .add_enabled(
                available,
                icons::button(Icon::Minus, "Unstage").style(egui::Button::small),
            )
            .clicked()
            .then(|| Mutation::Unstage(path.clone())),
        ChangeKind::Conflict => ui
            .add_enabled(
                available && !dirty,
                icons::button(Icon::Commit, "Stage resolution").style(egui::Button::small),
            )
            .on_hover_text("Stage the saved result after editing the working file.")
            .on_disabled_hover_text("Save the edited file before staging its resolution.")
            .clicked()
            .then(|| Mutation::StageResolution(path.clone())),
    }
}

fn conflict_preview(
    ui: &mut egui::Ui,
    selection: &Selection,
    conflict: &Conflict,
    view: &mut ConflictView,
) {
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(view, ConflictView::Base, "Base");
        ui.selectable_value(view, ConflictView::Current, "Current");
        ui.selectable_value(view, ConflictView::Incoming, "Incoming");
    });
    let text = match view {
        ConflictView::Base => &conflict.base,
        ConflictView::Current => &conflict.current,
        ConflictView::Incoming => &conflict.incoming,
    };
    if let Some(text) = text {
        code_preview(ui, (selection, *view), text);
    } else {
        ui.weak("The file is absent in this version.");
    }
}

fn code_preview(ui: &mut egui::Ui, id: impl std::hash::Hash, text: &str) {
    if text.is_empty() {
        ui.weak("No text changes.");
        return;
    }
    let lines: Vec<_> = text.lines().collect();
    let line_height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both()
        .id_salt(("git-preview", id))
        .auto_shrink([false, false])
        .show_rows(ui, line_height, lines.len(), |ui, range| {
            for line in &lines[range] {
                let line = line
                    .char_indices()
                    .nth(4_000)
                    .map_or(*line, |(end, _)| &line[..end]);
                ui.add(
                    egui::Label::new(RichText::new(line).monospace().weak())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_editor_accepts_one_side_and_queues_the_reviewed_result() {
        let root = tempfile::tempdir().unwrap();
        let path = PathBuf::from("example.txt");
        let mut panel = GitPanel::new(root.path().to_path_buf());
        panel.status = Some(Ok(Some(Repository {
            root: root.path().to_path_buf(),
            branch: "main".into(),
            detached: false,
            branches: vec!["main".into()],
            entries: vec![],
            operation: Some(Operation::Merge),
            rebase_editing: false,
            head: None,
            remotes: vec![],
            upstream: None,
            push_target: None,
        })));
        panel.selected = Some(Selection {
            path: path.clone(),
            kind: ChangeKind::Conflict,
        });
        panel.review_change = true;
        let original = "head\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> topic\ntail\n";
        panel.preview = Some(Preview::Conflict(Conflict {
            working: Some(original.into()),
            base: Some("head\nbase\ntail\n".into()),
            current: Some("head\nours\ntail\n".into()),
            incoming: Some("head\ntheirs\ntail\n".into()),
            stages: [
                None,
                Some("base".into()),
                Some("ours".into()),
                Some("theirs".into()),
            ],
        }));
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::apply_style(&ctx);
        let render = |panel: &mut GitPanel, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1024.0, 740.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        panel.commit_ui(ui, false, true);
                    });
                    panel.review_dialogs(ctx, false);
                },
            )
        };
        let click = |panel: &mut GitPanel, label: &str| {
            let frame = render(panel, vec![]);
            let bounds = frame
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap_or_else(|| panic!("missing Git control {label}"));
            let pos = egui::pos2(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            );
            for pressed in [true, false] {
                render(
                    panel,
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
        };
        click(&mut panel, "Open merge editor…");
        assert_eq!(panel.merge_editor.as_deref(), Some(path.as_path()));
        click(&mut panel, "Accept incoming");
        assert!(panel.has_merge_drafts());
        click(&mut panel, "Save and stage result");
        let Some(Mutation::ResolveText(ref result)) = panel.action else {
            panic!("the merge editor did not queue staging");
        };
        assert_eq!(result.original, original);
        assert_eq!(result.result, "head\ntheirs\ntail\n");
    }
}
