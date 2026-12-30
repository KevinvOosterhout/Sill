use super::{Advanced, Loaded, rebase_plan};
use crate::{
    git::{
        context_item, context_menu,
        log::{Branch, ListView, Log, Scope},
        menu_operations::Strategy,
        menu_refs::Action as RefAction,
        repository::{Mutation, Repository},
        workflows::{Data, Query},
    },
    icons::{self, Icon},
    theme,
};
use eframe::egui::{self, RichText};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct View {
    pub scope: Scope,
    pub reveal: Option<String>,
    branches: Vec<Branch>,
    branch_filter: String,
    pub action: Option<Action>,
    search: String,
    term: String,
    matches: Vec<usize>,
    match_index: Option<usize>,
    jump: Option<usize>,
}

impl View {
    pub fn loaded(&mut self, log: &Log) {
        self.branches.clone_from(&log.branches);
        self.update_matches(log);
        if let Some(id) = self.reveal.take() {
            self.jump = log.rows.iter().position(|row| row.id == id);
        }
    }

    fn update_matches(&mut self, log: &Log) {
        self.matches.clear();
        if !self.term.is_empty() {
            self.matches.extend(
                log.rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.matches(&self.term))
                    .map(|(index, _)| index),
            );
        }
        self.match_index = None;
    }

    fn branch_choices(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        ready: bool,
        can_update: bool,
    ) -> Option<Change> {
        let mut change = None;
        if ui
            .add(icons::button(Icon::Git, "All branches").style(|button| {
                button
                    .selected(self.scope.branch.is_none())
                    .frame_when_inactive(false)
            }))
            .clicked()
        {
            change = Some(Change::Branch(None, false));
        }
        let filter = self.branch_filter.trim().to_lowercase();
        for (remote, heading) in [(false, "Local branches"), (true, "Remote branches")] {
            let mut branches = self
                .branches
                .iter()
                .filter(|branch| {
                    branch.remote == remote
                        && (filter.is_empty() || branch.label.to_lowercase().contains(&filter))
                })
                .peekable();
            if branches.peek().is_none() {
                continue;
            }
            egui::CollapsingHeader::new(RichText::new(heading).strong())
                .default_open(true)
                .show(ui, |ui| {
                    for branch in branches {
                        let current = !remote && !repo.detached && branch.label == repo.branch;
                        let label = RichText::new(&branch.label);
                        let label = if current { label.strong() } else { label };
                        let row = ui
                            .add(
                                icons::button(
                                    if current {
                                        Icon::Commit
                                    } else if remote {
                                        Icon::Fetch
                                    } else {
                                        Icon::Git
                                    },
                                    label,
                                )
                                .style(|button| {
                                    button
                                        .selected(self.scope.branch.as_ref() == Some(branch))
                                        .frame_when_inactive(false)
                                        .truncate()
                                }),
                            )
                            .on_hover_text(if current {
                                "Current branch"
                            } else {
                                &branch.label
                            });
                        if row.clicked() {
                            change = Some(Change::Branch(Some(branch.clone()), false));
                        }
                        context_menu(&row, |ui| {
                            if context_item(ui, true, Icon::History, "Show Branch History") {
                                change = Some(Change::Branch(Some(branch.clone()), false));
                            }
                            if context_item(
                                ui,
                                !current && repo.head.is_some(),
                                Icon::Diff,
                                "Compare with Current",
                            ) {
                                change = Some(Change::Branch(Some(branch.clone()), true));
                            }
                            ui.separator();
                            if context_item(
                                ui,
                                ready && !current,
                                Icon::Forward,
                                if remote {
                                    "Check Out as Tracking Branch"
                                } else {
                                    "Check Out"
                                },
                            ) {
                                self.action = Some(Action::Checkout(branch.clone()));
                            }
                            if let Some(reference) = branch.reference() {
                                if context_item(ui, ready, Icon::Plus, "New Branch from Here…") {
                                    self.action = Some(Action::NewRef(
                                        RefAction::NewBranch,
                                        reference.to_owned(),
                                    ));
                                }
                                if context_item(
                                    ui,
                                    can_update && !current,
                                    Icon::Merge,
                                    "Merge into Current…",
                                ) {
                                    self.action = Some(Action::Integrate(
                                        Strategy::Merge,
                                        reference.to_owned(),
                                    ));
                                }
                                if context_item(
                                    ui,
                                    can_update && !current,
                                    Icon::Rebase,
                                    "Rebase Current onto This Branch…",
                                ) {
                                    self.action = Some(Action::Integrate(
                                        Strategy::Rebase,
                                        reference.to_owned(),
                                    ));
                                }
                            }
                            ui.separator();
                            if context_item(ui, true, Icon::Copy, "Copy Branch Name") {
                                ui.ctx().copy_text(branch.label.clone());
                            }
                        });
                    }
                });
        }
        change
    }

    fn toolbar(
        &mut self,
        ui: &mut egui::Ui,
        log: Option<&Log>,
        repo: &Repository,
        availability: LogAvailability,
        show_picker: bool,
    ) -> Option<Change> {
        let mut change = None;
        ui.horizontal_wrapped(|ui| {
            if show_picker {
                let label = self.scope.branch.as_ref().map_or_else(
                    || "All branches".to_owned(),
                    |branch| {
                        if self.scope.compare_with_current {
                            format!("{} vs Current", branch.label)
                        } else {
                            branch.label.clone()
                        }
                    },
                );
                change = egui::ComboBox::from_id_salt("git-history-branch")
                    .selected_text(label)
                    .width((ui.available_width() * 0.26).clamp(124.0, 210.0))
                    .truncate()
                    .show_ui(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                self.branch_choices(
                                    ui,
                                    repo,
                                    availability.ready,
                                    availability.can_update,
                                )
                            })
                            .inner
                    })
                    .inner
                    .flatten();
            } else if self.scope.compare_with_current {
                ui.label("Commits unique to selected branch");
            }
            let label = ui.label("Find commits");
            let input = ui
                .add(
                    theme::text_field(&mut self.search)
                        .hint_text("Message, author, or hash")
                        .desired_width((ui.available_width() * 0.39).clamp(115.0, 245.0))
                        .char_limit(128),
                )
                .labelled_by(label.id);
            if input.changed() {
                self.term = self.search.trim().to_lowercase();
                if let Some(log) = log {
                    self.update_matches(log);
                    self.jump = self.matches.first().copied();
                }
            }
            if let Some(log) = log {
                if !self.term.is_empty() {
                    let enabled = !self.matches.is_empty();
                    let previous =
                        icons::toolbar(ui, enabled, Icon::Back, "Previous Match").clicked();
                    let next = icons::toolbar(ui, enabled, Icon::Forward, "Next Match").clicked();
                    let enter = enabled
                        && input.lost_focus()
                        && ui.input(|events| events.key_pressed(egui::Key::Enter));
                    if enabled && (previous || next || enter) {
                        let count = self.matches.len();
                        let index = match self.match_index {
                            Some(index) if previous => (index + count - 1) % count,
                            Some(index) if next => (index + 1) % count,
                            None if previous => count - 1,
                            _ => 0,
                        };
                        self.match_index = Some(index);
                        let row = self.matches[index];
                        self.jump = Some(row);
                        change = Some(Change::Select(log.rows[row].id.clone()));
                    }
                    ui.weak(format!("{} matches", self.matches.len()));
                }
                if log.has_older {
                    if self.scope.limit < crate::git::log::MAX_COMMITS {
                        if ui
                            .add(
                                icons::button(Icon::History, "Load Older")
                                    .style(|button| button.frame_when_inactive(false)),
                            )
                            .clicked()
                        {
                            change = Some(Change::Older);
                        }
                    } else {
                        ui.weak(format!("Showing latest {}", self.scope.limit));
                    }
                }
            }
        });
        change
    }
}

#[derive(Clone, Copy)]
struct LogAvailability {
    available: bool,
    ready: bool,
    can_update: bool,
}

pub(in crate::git) enum Action {
    Checkout(Branch),
    NewRef(RefAction, String),
    Integrate(Strategy, String),
    FileHistory(PathBuf),
}

enum Change {
    Branch(Option<Branch>, bool),
    Older,
    Select(String),
}

impl Advanced {
    pub(super) fn select_log_commit(&mut self, id: String) {
        if self.detail.as_ref().is_some_and(
            |slot| matches!(&slot.query, Query::CommitDetails(active) if active == &id),
        ) {
            return;
        }
        self.loading.retain(|query| matches!(query, Query::Log(_)));
        let query = Query::CommitDetails(id.clone());
        self.detail = Some(Loaded {
            query: query.clone(),
            data: None,
        });
        self.loading.push_back(query);
        self.set_log_patch(Query::CommitPatch {
            id,
            paths: Vec::new(),
        });
    }

    fn set_log_patch(&mut self, query: Query) {
        if self.patch.as_ref().is_some_and(|slot| slot.query == query) {
            return;
        }
        self.loading
            .retain(|query| !matches!(query, Query::CommitPatch { .. }));
        self.patch = Some(Loaded {
            query: query.clone(),
            data: None,
        });
        self.loading.push_back(query);
    }

    pub(super) fn show_log(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        available: bool,
        dirty: bool,
    ) -> Option<Mutation> {
        let mut change = None;
        let width = ui.available_width();
        let ready = available && !dirty && repo.operation.is_none();
        let availability = LogAvailability {
            available,
            ready,
            can_update: ready && super::super::can_update_branch(repo),
        };
        let action = if width >= 760.0 {
            let mut action = None;
            crate::tool_window::split_at(
                ui,
                (width * 0.19).clamp(138.0, 225.0),
                |branches, body| {
                    branches.horizontal(|ui| {
                        ui.label(RichText::new("Branches").strong());
                        if icons::toolbar(ui, ready, Icon::Plus, "New Branch…").clicked() {
                            self.history.action =
                                Some(Action::NewRef(RefAction::NewBranch, "HEAD".into()));
                        }
                    });
                    branches.add(
                        theme::text_field(&mut self.history.branch_filter)
                            .hint_text("Find branches")
                            .char_limit(128)
                            .desired_width(f32::INFINITY),
                    );
                    branches.separator();
                    egui::ScrollArea::vertical()
                        .id_salt("git-log-branches")
                        .show(branches, |ui| {
                            change = self.history.branch_choices(
                                ui,
                                repo,
                                ready,
                                availability.can_update,
                            );
                        });
                    action = self.log_content(body, repo, dirty, availability, false);
                },
            );
            action
        } else {
            self.log_content(ui, repo, dirty, availability, true)
        };
        self.apply_log_change(change);
        action
    }

    fn log_content(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        dirty: bool,
        availability: LogAvailability,
        show_picker: bool,
    ) -> Option<Mutation> {
        let log = self.primary.as_ref().and_then(|loaded| match &loaded.data {
            Some(Ok(Data::Log(log))) => Some(log),
            _ => None,
        });
        let change = self
            .history
            .toolbar(ui, log, repo, availability, show_picker);
        self.apply_log_change(change);

        ui.separator();
        let mut selected = None;
        let mut requested_selection = None;
        let mut requested_rebase = None;
        let mut action = None;
        let width = ui.available_width();
        crate::tool_window::split_at(
            ui,
            width * if width >= 820.0 { 0.57 } else { 0.51 },
            |list, detail| {
                if let Some(Data::Log(log)) =
                    self.primary.as_mut().and_then(|loaded| loaded.show(list))
                {
                    if log.rows.is_empty() && self.history.scope.compare_with_current {
                        list.weak("No commits unique to this branch.");
                        return;
                    }
                    let active = self.detail.as_ref().and_then(|loaded| match &loaded.query {
                        Query::CommitDetails(id) | Query::Rebase(id) => Some(id.as_str()),
                        _ => None,
                    });
                    selected = log.ui_with_context(
                        list,
                        ListView {
                            salt: "git-commit-list",
                            selected: active,
                            jump: self.history.jump.take(),
                            search: &self.history.term,
                        },
                        list.available_height().max(0.0),
                        |row, id| {
                            context_menu(row, |ui| {
                                if context_item(ui, true, Icon::Diff, "Show Changes") {
                                    requested_selection = Some(id.to_owned());
                                }
                                if context_item(ui, true, Icon::Copy, "Copy Revision") {
                                    ui.ctx().copy_text(id.to_owned());
                                }
                                ui.separator();
                                if context_item(
                                    ui,
                                    availability.ready,
                                    Icon::Plus,
                                    "New Branch from Here…",
                                ) {
                                    self.history.action =
                                        Some(Action::NewRef(RefAction::NewBranch, id.to_owned()));
                                }
                                if context_item(ui, availability.available, Icon::Tag, "New Tag…")
                                {
                                    self.history.action =
                                        Some(Action::NewRef(RefAction::NewTag, id.to_owned()));
                                }
                                if context_item(
                                    ui,
                                    availability.can_update && repo.head.as_deref() != Some(id),
                                    Icon::Rebase,
                                    "Prepare Interactive Rebase…",
                                ) {
                                    requested_rebase = Some(id.to_owned());
                                }
                            });
                        },
                    );
                }
                action = self.show_commit_inspector(detail, repo, availability.available, dirty);
            },
        );
        if let Some(id) = requested_rebase {
            self.prepare_log_rebase(id);
        } else if let Some(id) = requested_selection.or(selected) {
            self.select_log_commit(id);
        }
        action
    }

    fn apply_log_change(&mut self, change: Option<Change>) {
        match change {
            Some(Change::Branch(branch, compare_with_current))
                if self.history.scope.branch != branch
                    || self.history.scope.compare_with_current != compare_with_current =>
            {
                self.history.scope = Scope {
                    branch,
                    compare_with_current,
                    ..Scope::default()
                };
                self.detail = None;
                self.patch = None;
                self.loading.clear();
                self.history.reveal = None;
                self.history.jump = Some(0);
                self.reload_log();
            }
            Some(Change::Older) => {
                self.history.scope.load_older();
                self.reload_log();
            }
            Some(Change::Select(id)) => self.select_log_commit(id),
            _ => {}
        }
    }

    fn reload_log(&mut self) {
        let query = Query::Log(self.history.scope.clone());
        self.loading
            .retain(|pending| !matches!(pending, Query::Log(_)));
        self.primary = Some(Loaded {
            query: query.clone(),
            data: None,
        });
        self.loading.push_front(query);
    }

    fn prepare_log_rebase(&mut self, id: String) {
        let query = Query::Rebase(id);
        self.patch = None;
        self.loading.retain(|query| matches!(query, Query::Log(_)));
        self.loading.push_back(query.clone());
        self.detail = Some(Loaded { query, data: None });
    }

    fn show_commit_inspector(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        available: bool,
        dirty: bool,
    ) -> Option<Mutation> {
        let Some(loaded) = &mut self.detail else {
            ui.weak("Select a commit to inspect its changes.");
            return None;
        };
        if let Query::Rebase(id) = &loaded.query {
            let id = id.clone();
            if ui
                .add(icons::button(Icon::Back, "Back to Commit"))
                .clicked()
            {
                self.select_log_commit(id);
                return None;
            }
            return rebase_plan(
                ui,
                loaded,
                available && !dirty && repo.entries.is_empty() && repo.operation.is_none(),
            );
        }
        let Query::CommitDetails(id) = &loaded.query else {
            return None;
        };
        let id = id.clone();

        let mut rebase = false;
        ui.horizontal_wrapped(|ui| {
            ui.monospace(&id[..id.len().min(9)]).on_hover_text(&id);
            if icons::toolbar(ui, true, Icon::Copy, "Copy Hash").clicked() {
                ui.ctx().copy_text(id.clone());
            }
            let menu = ui.add(
                icons::button(Icon::More, "Commit Actions")
                    .style(|button| button.frame_when_inactive(false)),
            );
            theme::menu(&menu).show(|ui| {
                if ui
                    .add_enabled(
                        available
                            && !dirty
                            && !repo.detached
                            && repo.operation.is_none()
                            && repo.head.as_deref() != Some(&id),
                        icons::button(Icon::Rebase, "Prepare interactive rebase…"),
                    )
                    .clicked()
                {
                    rebase = true;
                    ui.close();
                }
            });
        });
        if rebase {
            self.prepare_log_rebase(id);
            return None;
        }
        let next = if let Some(Data::CommitDetails(details)) = loaded.show(ui) {
            let subject = details.message.lines().next().unwrap_or("(No subject)");
            ui.add(egui::Label::new(RichText::new(subject).strong()).truncate())
                .on_hover_text(subject);
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{} · {}", details.author, details.date)).weak(),
                )
                .truncate(),
            );
            if let Some((_, body)) = details.message.split_once('\n')
                && !body.trim().is_empty()
            {
                ui.collapsing("Commit Message", |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(90.0)
                        .show(ui, |ui| {
                            ui.label(body.trim());
                        });
                });
            }
            if details.files.is_empty() {
                ui.weak("This commit has no file changes.");
                return None;
            }
            let active_path = self.patch.as_ref().and_then(|patch| match &patch.query {
                Query::CommitPatch { paths, .. } => paths.last(),
                _ => None,
            });
            let mut select_file = |ui: &mut egui::Ui, range: std::ops::Range<usize>| {
                let mut next = None;
                let all_changes = usize::from(details.files.len() > 1);
                for index in range {
                    if index < all_changes {
                        if ui
                            .selectable_label(active_path.is_none(), "All Changes")
                            .clicked()
                        {
                            next = Some(Query::CommitPatch {
                                id: id.clone(),
                                paths: Vec::new(),
                            });
                        }
                        continue;
                    }
                    let file = &details.files[index - all_changes];
                    let name = match &file.previous {
                        Some(previous) => {
                            format!("{} → {}", previous.display(), file.path.display())
                        }
                        None => file.path.display().to_string(),
                    };
                    let chosen = active_path == Some(&file.path)
                        || (active_path.is_none() && details.files.len() == 1);
                    let row = ui
                        .add(
                            icons::button(Icon::File, format!("{}  {name}", file.status)).style(
                                |button| {
                                    button
                                        .selected(chosen)
                                        .frame_when_inactive(false)
                                        .truncate()
                                },
                            ),
                        )
                        .on_hover_text(&name);
                    let mut show_diff = row.clicked() || row.secondary_clicked();
                    context_menu(&row, |ui| {
                        show_diff |= context_item(ui, true, Icon::Diff, "Show Diff");
                        if context_item(ui, true, Icon::History, "Show File History") {
                            self.history.action =
                                Some(Action::FileHistory(repo.root.join(&file.path)));
                        }
                        if context_item(ui, true, Icon::Copy, "Copy Repository-Relative Path") {
                            ui.ctx().copy_text(file.path.to_string_lossy().into_owned());
                        }
                    });
                    if show_diff {
                        next = Some(Query::CommitPatch {
                            id: id.clone(),
                            paths: file.paths(),
                        });
                    }
                }
                next
            };
            let mut files = |ui: &mut egui::Ui, height| {
                egui::ScrollArea::vertical()
                    .id_salt((&id, "commit-files"))
                    .max_height(height)
                    .show_rows(
                        ui,
                        ui.spacing().interact_size.y,
                        details.files.len() + usize::from(details.files.len() > 1),
                        &mut select_file,
                    )
                    .inner
            };
            let heading = format!("Changed Files ({})", details.files.len());
            let next = if ui.available_height() < 175.0 {
                let label =
                    active_path.map_or_else(|| heading.clone(), |path| path.display().to_string());
                egui::ComboBox::from_id_salt("commit-changed-files-picker")
                    .selected_text(label)
                    .truncate()
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        let selected = files(ui, 240.0);
                        if selected.is_some() {
                            ui.close();
                        }
                        selected
                    })
                    .inner
                    .flatten()
            } else {
                let height = (ui.available_height() * 0.30).clamp(35.0, 115.0);
                egui::CollapsingHeader::new(heading)
                    .id_salt("commit-changed-files")
                    .default_open(true)
                    .show(ui, |ui| files(ui, height))
                    .body_returned
                    .flatten()
            };
            ui.separator();
            next
        } else {
            None
        };
        if let Some(query) = next {
            self.set_log_patch(query);
        }
        if let Some(patch) = &mut self.patch {
            let preview = egui::Id::new(&patch.query);
            if let Some(Data::Patch(patch)) = patch.show(ui) {
                patch.ui(ui, preview);
            }
        }
        None
    }
}
