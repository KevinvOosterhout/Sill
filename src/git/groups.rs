use super::{
    repository::{ChangeKind, Repository},
    workflows::Stash,
};
use crate::icons::{self, Icon};
use crate::theme::{self, dialog};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

const GROUP_LIMIT: usize = 64;
const FILE_LIMIT: usize = 2048;
const MAX_PROJECT_BYTES: u64 = 512 * 1024;

#[derive(Clone, Deserialize, Serialize)]
struct Group {
    name: String,
    paths: BTreeSet<PathBuf>,
}

pub(super) struct ChangeGroups {
    store: Option<PathBuf>,
    groups: Vec<Group>,
    selected: usize,
    name: String,
    filter: String,
    open: bool,
    loaded: bool,
    changed: bool,
    failed: bool,
    pending: Option<Receiver<io::Result<Option<Vec<Group>>>>>,
    review: Option<GroupReview>,
}

impl ChangeGroups {
    pub fn new(root: &Path) -> Self {
        let store = std::env::var_os("SILL_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::data_local_dir().map(|directory| directory.join("Sill")))
            .map(|data| {
                let identity = root
                    .as_os_str()
                    .as_encoded_bytes()
                    .iter()
                    .fold(0xcbf29ce484222325_u64, |hash, byte| {
                        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
                    });
                data.join("change-groups")
                    .join(format!("{identity:016x}.json"))
            });
        Self {
            store,
            groups: Vec::new(),
            selected: 0,
            name: String::new(),
            filter: String::new(),
            open: false,
            loaded: false,
            changed: false,
            failed: false,
            pending: None,
            review: None,
        }
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(request) = &self.pending {
            let result = match request.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    Err(io::Error::other("Change groups worker stopped."))
                }
            };
            self.pending = None;
            match result {
                Ok(Some(groups)) => {
                    self.groups = groups;
                    self.loaded = true;
                    self.failed = false;
                }
                Ok(None) => self.failed = false,
                Err(error) => {
                    self.failed = true;
                    super::toast::report(ctx, error.to_string());
                }
            }
        }
        let Some(path) = self.store.clone() else {
            self.loaded = true;
            return;
        };
        if self.failed || self.loaded && !self.changed || !self.loaded && !self.open {
            return;
        }
        let data = self.loaded.then(|| self.groups.clone());
        self.changed = false;
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::spawn(move || {
            let result = if let Some(groups) = data {
                save(&path, &groups).map(|()| None)
            } else {
                load(&path).map(Some)
            };
            if sender.send(result).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        });
        self.pending = Some(receiver);
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        can_change_disk: bool,
        message: &str,
    ) -> Option<super::Mutation> {
        if ui
            .add(
                icons::button(Icon::Project, "Change groups…")
                    .style(|button| button.frame_when_inactive(false)),
            )
            .clicked()
        {
            self.open = true;
            ui.ctx().request_repaint();
        }
        if !self.open {
            return None;
        }
        let mut action = None;
        let mut close = false;
        let response = dialog::show(ui.ctx(), egui::Id::new("git-change-groups"), 600.0, |ui| {
            dialog::heading(ui, "Change Groups");
            if let Some(review) = &mut self.review {
                if let Some(job) = review.ui(ui, can_change_disk) {
                    action = Some(super::Mutation::CommitGroup(job));
                }
                if ui.button("Back to group").clicked() {
                    self.review = None;
                }
                return;
            }
            if self.failed {
                ui.weak("Change groups unavailable.");
                if ui.add(icons::button(Icon::Refresh, "Retry")).clicked() {
                    self.failed = false;
                    self.changed |= self.loaded;
                }
            }
            if !self.loaded {
                if !self.failed {
                    ui.spinner();
                }
                close = dialog::footer(ui, |ui| {
                    ui.add(icons::action_button(Icon::Close, "Close")).clicked()
                });
                return;
            }

            ui.horizontal_wrapped(|ui| {
                ui.add(
                    theme::text_field(&mut self.name)
                        .desired_width(245.0)
                        .hint_text("New group name")
                        .char_limit(80),
                );
                let name = self.name.trim();
                let allowed = !name.is_empty()
                    && self.groups.len() < GROUP_LIMIT
                    && self.groups.iter().all(|group| group.name != name);
                if ui
                    .add_enabled(allowed, icons::action_button(Icon::Plus, "Create"))
                    .clicked()
                {
                    self.groups.push(Group {
                        name: name.into(),
                        paths: BTreeSet::new(),
                    });
                    self.selected = self.groups.len() - 1;
                    self.name.clear();
                    self.changed = true;
                }
            });
            egui::ComboBox::from_id_salt("change-group-select")
                .selected_text(
                    self.groups
                        .get(self.selected)
                        .map_or("Select a group", |group| &group.name),
                )
                .show_ui(ui, |ui| {
                    for (index, group) in self.groups.iter().enumerate() {
                        ui.selectable_value(&mut self.selected, index, &group.name);
                    }
                });
            let mut remove = false;
            if let Some(group) = self.groups.get_mut(self.selected) {
                ui.add(
                    theme::text_field(&mut self.filter)
                        .desired_width(f32::INFINITY)
                        .hint_text("Filter changed files")
                        .char_limit(240),
                );
                let filter = self.filter.to_lowercase();
                let entries: Vec<_> = repo
                    .entries
                    .iter()
                    .filter(|entry| {
                        !entry.includes(ChangeKind::Conflict)
                            && entry
                                .path
                                .to_string_lossy()
                                .to_lowercase()
                                .contains(&filter)
                    })
                    .collect();
                if entries.is_empty() {
                    ui.weak("No matching working changes.");
                }
                egui::ScrollArea::vertical()
                    .max_height(dialog::remaining_height(ui, 95.0).clamp(75.0, 265.0))
                    .show_rows(ui, theme::CONTROL_HEIGHT, entries.len(), |ui, rows| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        for entry in &entries[rows] {
                            let mut checked = group.paths.contains(&entry.path);
                            if ui
                                .add_enabled(
                                    checked || group.paths.len() < FILE_LIMIT,
                                    egui::Checkbox::new(&mut checked, entry.path.to_string_lossy()),
                                )
                                .on_hover_text(entry.path.to_string_lossy())
                                .changed()
                            {
                                if checked {
                                    group.paths.insert(entry.path.clone());
                                } else {
                                    group.paths.remove(&entry.path);
                                }
                                self.changed = true;
                            }
                        }
                    });
                ui.horizontal_wrapped(|ui| {
                    let paths: Vec<_> = repo.entries.iter()
                        .filter(|entry| !entry.includes(ChangeKind::Conflict) && group.paths.contains(&entry.path))
                        .map(|entry| entry.path.clone()).collect();
                    let available = !paths.is_empty() && can_change_disk && repo.operation.is_none();
                    if ui.add_enabled(available, icons::button(Icon::Save, "Shelve group")).on_hover_text("Save these files as a Git stash and remove their changes from the working tree.").clicked() {
                        action = Some(super::Mutation::Stash(Stash::SavePaths { message: group.name.clone(), paths:paths.clone() }));
                    }
                    if ui.add_enabled(
                        available && !message.trim().is_empty(), egui::Button::new("Review group commit…")
                    ).on_disabled_hover_text("Save files and enter a message in Commit first.").clicked() {
                        self.review = Some(GroupReview::start(repo.root.clone(), paths, message.to_owned()));
                    }
                    remove = ui.add(icons::button(Icon::Trash, "Remove group")).on_hover_text("Remove the group name and membership. Files are unaffected.").clicked();
                });
            }
            if remove {
                self.groups.remove(self.selected);
                self.selected = self.selected.min(self.groups.len().saturating_sub(1));
                self.changed = true;
            }
            close = dialog::footer(ui, |ui| {
                icons::primary_action(ui, true, Icon::Commit, "Done").clicked()
            });
        });
        if self.changed {
            ui.ctx().request_repaint();
        }
        self.open = !(close || response.should_close() || action.is_some());
        if !self.open {
            self.review = None;
        }
        action
    }
}

fn load(path: &Path) -> io::Result<Vec<Group>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_PROJECT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PROJECT_BYTES {
        return Err(io::Error::other(
            "Change groups file exceeds the project limit.",
        ));
    }
    let value: Vec<Group> = serde_json::from_slice(&bytes)?;
    if value.len() > GROUP_LIMIT || value.iter().any(|entry| entry.paths.len() > FILE_LIMIT) {
        return Err(io::Error::other(
            "Change groups file exceeds the item limit.",
        ));
    }
    Ok(value)
}

fn save(path: &Path, groups: &[Group]) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing change groups folder."))?;
    let content = serde_json::to_vec_pretty(groups)?;
    if content.len() as u64 > MAX_PROJECT_BYTES {
        return Err(io::Error::other(
            "Change groups file exceeds the project limit.",
        ));
    }
    fs::create_dir_all(directory)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    pending.write_all(&content)?;
    pending.persist(path)?;
    Ok(())
}

use super::{
    diff_view::Patch,
    repository::{self, Result as GitResult},
    workflows::{Cancellation, execute},
};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct GroupCommit {
    root: PathBuf,
    head: String,
    branch: String,
    paths: Vec<PathBuf>,
    pub message: String,
    patch: Patch,
}

impl GroupCommit {
    pub(super) fn prepare(
        root: &Path,
        paths: Vec<PathBuf>,
        message: String,
        cancel: &Cancellation,
    ) -> GitResult<Self> {
        let repo = repository::snapshot(root)?.ok_or("Repository unavailable.")?;
        let head = repo
            .head
            .ok_or("Create an initial commit before using group commits.")?;
        if repo.operation.is_some()
            || paths.is_empty()
            || message.trim().is_empty()
            || paths.len() > 256
        {
            return Err(
                "Finish pending Git operations and select 1–256 files with a commit message."
                    .into(),
            );
        }
        // Never replace a partial staging decision. Stage a new file explicitly first.
        for path in &paths {
            let entry = repo
                .entries
                .iter()
                .find(|e| e.path == *path)
                .ok_or("Group changed. Review it again.")?;
            if entry.includes(ChangeKind::Conflict)
                || entry.status(ChangeKind::Working) == b'?'
                || entry.includes(ChangeKind::Staged) && entry.includes(ChangeKind::Working)
            {
                return Err(format!(
                    "{} is untracked, conflicted or partially staged. Resolve or stage it explicitly first.",
                    path.display()
                ));
            }
        }
        let mut git = repository::command(root);
        git.args([
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--binary",
            "--full-index",
            &head,
            "--",
        ])
        .args(&paths);
        let bytes = execute(git, cancel)?;
        if bytes.is_empty()
            || bytes.len() >= 512 * 1024
            || bytes.ends_with(b"[Output limited to 512 KiB.]\n")
        {
            return Err(
                "No changes or the diff is too large to review. Try a smaller group.".into(),
            );
        }
        let text =
            String::from_utf8(bytes).map_err(|_| "Use the staging area for non-UTF-8 diffs.")?;
        Ok(Self {
            root: root.into(),
            head,
            branch: repo.branch,
            paths,
            message,
            patch: Patch::new(text),
        })
    }
    pub fn apply(self, root: &Path, cancel: &Cancellation) -> GitResult<String> {
        if self != Self::prepare(root, self.paths.clone(), self.message.clone(), cancel)? {
            return Err("The branch or files changed. Review the group again.".into());
        }
        let mut git = repository::command(root);
        git.args([
            "--literal-pathspecs",
            "commit",
            "--only",
            "--message",
            &self.message,
            "--",
        ])
        .args(&self.paths);
        execute(git, cancel)?;
        Ok(format!("Committed {} group files.", self.paths.len()))
    }
}

struct GroupReview {
    pending: Receiver<GitResult<GroupCommit>>,
    result: Option<GitResult<GroupCommit>>,
    cancel: Cancellation,
}
impl Drop for GroupReview {
    fn drop(&mut self) {
        self.cancel.cancel()
    }
}
impl GroupReview {
    fn start(root: PathBuf, paths: Vec<PathBuf>, message: String) -> Self {
        let (sender, pending) = mpsc::channel();
        let cancel = Cancellation::default();
        let token = cancel.clone();
        std::thread::spawn(move || {
            let _ = sender.send(GroupCommit::prepare(&root, paths, message, &token));
        });
        Self {
            pending,
            result: None,
            cancel,
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, available: bool) -> Option<Box<GroupCommit>> {
        if self.result.is_none() {
            self.result = Some(match self.pending.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => {
                    Err("Preview interrupted. Return to group and retry.".into())
                }
                Err(TryRecvError::Empty) => {
                    ui.spinner();
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(50));
                    return None;
                }
            });
        }
        match self.result.as_ref()? {
            Err(error) => {
                ui.label(error);
            }
            Ok(job) => {
                ui.label(format!(
                    "{} files on {} · Other staged changes will be preserved.",
                    job.paths.len(),
                    job.branch
                ));
                ui.add(egui::Label::new(&job.message).truncate())
                    .on_hover_text(&job.message);
                let height = dialog::remaining_height(ui, 90.).clamp(75., 300.);
                ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                    job.patch.ui(ui, "group-review")
                });
                if ui
                    .add_enabled(available, egui::Button::new("Commit only these files"))
                    .clicked()
                {
                    return self.result.take()?.ok().map(Box::new);
                }
            }
        }
        None
    }
}
