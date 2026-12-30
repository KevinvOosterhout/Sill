use super::repository::{Mutation, Repository, Result};
use super::workflows::{Data, PullRequestDetail, Query, RebaseAction, Review, ReviewKind, Stash};
use super::{code_preview, diff_view::Patch};
use crate::{
    icons::{self, Icon},
    theme,
};
use eframe::egui::{self, RichText};
use std::collections::{HashMap, VecDeque};
use std::path::Path;

mod history;
pub(super) use history::Action as LogAction;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Log,
    Blame,
    Stashes,
    PullRequests,
}

#[derive(Default)]
pub(super) struct Advanced {
    tab: Tab,
    loading: VecDeque<Query>,
    primary: Option<Loaded>,
    detail: Option<Loaded>,
    patch: Option<Loaded>,
    history: history::View,
    stash_name: String,
    stash_untracked: bool,
    restore_index: bool,
    pub(super) review_drafts: HashMap<String, ReviewDraft>,
}

struct Loaded {
    query: Query,
    data: Option<Result<Data>>,
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReviewDraft {
    comments: Vec<super::workflows::LineComment>,
    head: String,
    kind: ReviewKind,
    body: String,
    show_diff: bool,
}

impl Advanced {
    pub fn take_request(&mut self) -> Option<Query> {
        self.loading.pop_front()
    }

    pub fn has_request(&self) -> bool {
        !self.loading.is_empty()
    }

    pub fn has_review_drafts(&self) -> bool {
        self.review_drafts
            .values()
            .any(|draft| !draft.body.is_empty() || !draft.comments.is_empty())
    }

    pub fn accepts(&self, query: &Query) -> bool {
        !self.loading.contains(query)
            && [&self.primary, &self.detail, &self.patch]
                .into_iter()
                .flatten()
                .any(|slot| &slot.query == query)
    }

    pub fn finish(&mut self, query: Query, result: Result<Data>) {
        if !self.accepts(&query) {
            return;
        }
        if let Ok(Data::Log(log)) = &result {
            self.history.loaded(log);
        }
        if let Some(slot) = [&mut self.primary, &mut self.detail, &mut self.patch]
            .into_iter()
            .flatten()
            .find(|slot| slot.query == query)
        {
            slot.data = Some(result);
        }
    }

    pub fn review_finished(&mut self, url: &str) {
        self.review_drafts.remove(url);
        self.refresh();
    }

    pub fn stash_dropped(&mut self, id: &str) {
        if self
            .detail
            .as_ref()
            .is_some_and(|slot| matches!(&slot.query, Query::Stash(selected) if selected == id))
        {
            self.detail = None;
        }
        self.refresh();
    }

    pub fn go_to_stashes(&mut self) {
        self.open_tab(Tab::Stashes, Query::Stashes);
    }

    pub fn go_to_pull_requests(&mut self) {
        self.open_tab(Tab::PullRequests, Query::PullRequests);
    }

    pub fn go_to_blame(&mut self, path: &Path) {
        self.open_tab(Tab::Blame, Query::Blame(path.to_path_buf()));
    }

    pub fn go_to_log(&mut self) {
        if self.tab != Tab::Log || self.primary.is_none() {
            self.open_tab(Tab::Log, Query::Log(self.history.scope.clone()));
        }
    }

    fn open_tab(&mut self, tab: Tab, query: Query) {
        self.loading.clear();
        self.detail = None;
        self.patch = None;
        self.tab = tab;
        self.primary = Some(Loaded {
            query: query.clone(),
            data: None,
        });
        self.loading.push_back(query);
    }

    pub fn go_to_commit(&mut self, revision: String) {
        self.history.scope.branch = None;
        self.history.scope.compare_with_current = false;
        self.open_tab(Tab::Log, Query::Log(self.history.scope.clone()));
        self.history.reveal = Some(revision.clone());
        self.select_log_commit(revision);
    }

    pub fn take_log_action(&mut self) -> Option<LogAction> {
        self.history.action.take()
    }

    pub fn refresh(&mut self) {
        self.loading.clear();
        for slot in [&mut self.primary, &mut self.detail, &mut self.patch]
            .into_iter()
            .flatten()
        {
            slot.data = None;
            self.loading.push_back(slot.query.clone());
        }
    }

    pub fn reset_repository(&mut self) {
        self.primary = None;
        self.detail = None;
        self.patch = None;
        self.history = history::View::default();
        self.loading.clear();
    }

    pub fn tabs(&mut self, ui: &mut egui::Ui, active_file: Option<&Path>) {
        let last = self.tab;
        for (tab, icon, label) in [
            (Tab::Log, Icon::History, "Log"),
            (Tab::Blame, Icon::Edit, "Blame"),
            (Tab::Stashes, Icon::Save, "Stashes"),
            (Tab::PullRequests, Icon::Merge, "Pull Requests"),
        ] {
            if ui
                .add(
                    icons::button(icon, label).style(|button| {
                        button.selected(self.tab == tab).frame_when_inactive(false)
                    }),
                )
                .clicked()
            {
                self.tab = tab;
            }
        }
        if self.tab != last || self.tab == Tab::Blame || self.primary.is_none() {
            let query = match self.tab {
                Tab::Log => Some(Query::Log(self.history.scope.clone())),
                Tab::Blame => active_file.map(|path| Query::Blame(path.to_path_buf())),
                Tab::Stashes => Some(Query::Stashes),
                Tab::PullRequests => Some(Query::PullRequests),
            };
            if self.primary.as_ref().map(|slot| &slot.query) != query.as_ref() {
                self.loading.clear();
                self.detail = None;
                self.patch = None;
                self.primary = query.map(|query| {
                    self.loading.push_back(query.clone());
                    Loaded { query, data: None }
                });
                ui.ctx().request_repaint();
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        available: bool,
        dirty: bool,
    ) -> Option<Mutation> {
        let mut action = None;
        let mut next = None;
        match self.tab {
            Tab::Blame => {
                if let Some(loaded) = &mut self.primary {
                    if let Query::Blame(path) = &loaded.query {
                        ui.label(
                            path.strip_prefix(&repo.root)
                                .unwrap_or(path)
                                .display()
                                .to_string(),
                        );
                        ui.weak("Line annotations are based on the saved file.");
                    }
                    if let Some(Data::Text(text)) = loaded.show(ui) {
                        code_preview(ui, "git-blame", text);
                    }
                } else {
                    ui.weak("Open a tracked file to view its line history.");
                }
            }
            Tab::Log => return self.show_log(ui, repo, available, dirty),
            Tab::Stashes => {
                let selected_stash = self.primary.as_ref().and_then(|slot| match &slot.data {
                    Some(Ok(Data::Stashes(entries))) => entries
                        .iter()
                        .find(|entry| {
                            self.detail.as_ref().is_some_and(|loaded| {
                            matches!(&loaded.query, Query::Stash(id) if id == &entry.id)
                        })
                        })
                        .map(|entry| (entry.selector.clone(), entry.id.clone())),
                    _ => None,
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add(theme::text_field(&mut self.stash_name).hint_text("Stash message"));
                    ui.checkbox(&mut self.stash_untracked, "Include untracked");
                    if ui
                        .add_enabled(
                            available
                                && !dirty
                                && !repo.entries.is_empty()
                                && repo.operation.is_none(),
                            icons::button(Icon::Save, "Save stash"),
                        )
                        .clicked()
                    {
                        action = Some(Mutation::Stash(Stash::Save {
                            message: self.stash_name.clone(),
                            include_untracked: self.stash_untracked,
                        }));
                    }
                    if ui
                        .add_enabled(
                            available
                                && !dirty
                                && repo.contains_kind(super::repository::ChangeKind::Staged)
                                && repo.operation.is_none(),
                            icons::button(Icon::Save, "Shelve staged changes"),
                        )
                        .on_hover_text("Stage selected hunks in Commit before shelving.")
                        .clicked()
                    {
                        action = Some(Mutation::Stash(Stash::SaveStaged {
                            message: self.stash_name.trim().to_owned(),
                        }));
                    }
                });
                crate::tool_window::split(ui, |list, detail| {
                    if let Some(Data::Stashes(entries)) =
                        self.primary.as_mut().and_then(|slot| slot.show(list))
                    {
                        if entries.is_empty() {
                            list.weak("There are no stashes.");
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("git-stash-list")
                            .show(list, |ui| {
                                for entry in entries {
                                    let label = format!("{}  {}", entry.selector, entry.summary);
                                    let selected = self.detail.as_ref().is_some_and(|slot| {
                                        slot.query == Query::Stash(entry.id.clone())
                                    });
                                    if ui
                                        .add(egui::Button::selectable(selected, &label).truncate())
                                        .on_hover_text(label)
                                        .clicked()
                                    {
                                        next = Some(Query::Stash(entry.id.clone()));
                                    }
                                }
                            });
                    }
                    if let Some(loaded) = &mut self.detail {
                        if let Query::Stash(id) = &loaded.query {
                            detail.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.restore_index, "Restore staged state");
                                if ui
                                    .add_enabled(
                                        available && !dirty && repo.operation.is_none(),
                                        icons::button(Icon::Undo, "Apply stash"),
                                    )
                                    .on_hover_text("Apply the changes and keep the original stash.")
                                    .clicked()
                                {
                                    action = Some(Mutation::Stash(Stash::Apply {
                                        id: id.clone(),
                                        restore_index: self.restore_index,
                                    }));
                                }
                                if let Some((selector, id)) = &selected_stash
                                    && ui
                                        .add_enabled(
                                            available,
                                            icons::button(Icon::Trash, "Drop stash…"),
                                        )
                                        .clicked()
                                {
                                    action = Some(Mutation::Stash(Stash::Drop {
                                        selector: selector.clone(),
                                        id: id.clone(),
                                    }));
                                }
                            });
                        }
                        if let Some(Data::Patch(patch)) = loaded.show(detail) {
                            patch.ui(detail, "git-stash-diff");
                        }
                    } else {
                        detail.weak("Select a stash to inspect or apply it.");
                    }
                });
            }
            Tab::PullRequests => {
                crate::tool_window::split(ui, |list, detail| {
                    if let Some(Data::PullRequests(pulls)) =
                        self.primary.as_mut().and_then(|slot| slot.show(list))
                    {
                        if pulls.is_empty() {
                            list.weak("There are no open pull requests.");
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("git-pull-list")
                            .show(list, |ui| {
                                for pull in pulls {
                                    let label = format!(
                                        "#{}  {}{}",
                                        pull.number,
                                        if pull.is_draft { "[Draft] " } else { "" },
                                        pull.title
                                    );
                                    let selected = self.detail.as_ref().is_some_and(|slot| {
                                        slot.query == Query::PullRequest(pull.url.clone())
                                    });
                                    if ui
                                        .add(egui::Button::selectable(selected, &label).truncate())
                                        .on_hover_text(format!(
                                            "{label}\n{}",
                                            pull.author
                                                .as_ref()
                                                .map_or("", |author| author.login.as_str())
                                        ))
                                        .clicked()
                                    {
                                        next = Some(Query::PullRequest(pull.url.clone()));
                                    }
                                }
                            });
                    }
                    if let Some(loaded) = &mut self.detail {
                        let Query::PullRequest(url) = loaded.query.clone() else {
                            return;
                        };
                        let draft = self.review_drafts.entry(url.clone()).or_default();
                        if let Some(Data::PullRequest(info, diff)) = loaded.show(detail) {
                            if detail.add_enabled(available, egui::Button::new("New worktree from PR…"))
                                .on_hover_text("Uses the reviewed commit. Fetch the branch first if the commit is missing locally.")
                                .clicked()
                            {
                                self.history.action = Some(LogAction::NewRef(
                                    super::menu_refs::Action::NewWorktree, info.head_ref_oid.clone(),
                                ));
                            }
                            action = detail
                                .add_enabled_ui(available, |ui| {
                                    pull_request(ui, &url, info, diff, draft, available)
                                })
                                .inner;
                        }
                        if draft.body.is_empty()
                            && draft.comments.is_empty()
                            && draft.kind == ReviewKind::Comment
                            && !draft.show_diff
                        {
                            self.review_drafts.remove(&url);
                        }
                    } else {
                        detail.weak("Select a pull request to review it.");
                    }
                });
            }
        }
        if let Some(next) = next
            && self.detail.as_ref().is_none_or(|slot| slot.query != next)
        {
            self.loading.retain(|query| {
                self.primary
                    .as_ref()
                    .is_some_and(|slot| slot.query == *query)
            });
            self.detail = Some(Loaded {
                query: next.clone(),
                data: None,
            });
            self.loading.push_back(next);
        }
        action
    }
}

impl Loaded {
    fn show(&mut self, ui: &mut egui::Ui) -> Option<&mut Data> {
        match self.data.as_mut() {
            Some(Ok(data)) => Some(data),
            Some(Err(_)) => {
                ui.weak("Git results unavailable.");
                None
            }
            None => {
                ui.spinner();
                None
            }
        }
    }
}

fn rebase_plan(ui: &mut egui::Ui, loaded: &mut Loaded, enabled: bool) -> Option<Mutation> {
    let Data::Rebase(plan) = loaded.show(ui)? else {
        return None;
    };
    ui.label(format!(
        "Rebase onto {}",
        &plan.base[..plan.base.len().min(9)]
    ));
    ui.weak("Commits run in this order, starting at the top. Rebasing can change commit IDs.");
    let start = ui
        .add_enabled(
            enabled,
            icons::button(Icon::Rebase, "Start interactive rebase…"),
        )
        .on_disabled_hover_text("Save files and commit or stash work before rebasing.")
        .clicked();
    if start {
        return Some(Mutation::Rebase(plan.clone()));
    }
    let mut swap = None;
    let count = plan.commits.len();
    egui::ScrollArea::vertical()
        .id_salt("git-rebase-plan")
        .show(ui, |ui| {
            for (index, commit) in plan.commits.iter_mut().enumerate() {
                ui.push_id(commit.short_id().to_owned(), |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(index > 0, egui::Button::new("↑").small())
                            .on_hover_text("Move earlier")
                            .clicked()
                        {
                            swap = Some((index, index - 1));
                        }
                        if ui
                            .add_enabled(index + 1 < count, egui::Button::new("↓").small())
                            .on_hover_text("Move later")
                            .clicked()
                        {
                            swap = Some((index, index + 1));
                        }
                        egui::ComboBox::from_id_salt("action")
                            .selected_text(commit.action.label())
                            .show_ui(ui, |ui| {
                                for action in RebaseAction::ALL {
                                    ui.selectable_value(&mut commit.action, action, action.label());
                                }
                            });
                        ui.label(RichText::new(commit.short_id()).monospace());
                        ui.add(egui::Label::new(&commit.subject).truncate())
                            .on_hover_text(&commit.subject);
                    });
                });
            }
        });
    if let Some((from, to)) = swap {
        plan.commits.swap(from, to);
    }
    None
}

fn pull_request(
    ui: &mut egui::Ui,
    url: &str,
    info: &PullRequestDetail,
    diff: &Patch,
    draft: &mut ReviewDraft,
    available: bool,
) -> Option<Mutation> {
    ui.horizontal_wrapped(|ui| {
        ui.hyperlink_to("Open on GitHub", url);
        ui.label(format!("{} → {}", info.head_ref_name, info.base_ref_name));
        ui.selectable_value(&mut draft.show_diff, false, "Conversation");
        ui.selectable_value(&mut draft.show_diff, true, "Diff");
    });
    if let Some(checks) = &info.status_check_rollup
        && !checks.is_empty()
    {
        ui.collapsing(format!("CI · {} checks", checks.len()), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("pr-ci")
                .max_height(90.)
                .show(ui, |ui| {
                    for check in checks {
                        let label = check["name"]
                            .as_str()
                            .or_else(|| check["context"].as_str())
                            .unwrap_or("Check");
                        let state = ["conclusion", "state", "status"]
                            .into_iter()
                            .find_map(|field| check[field].as_str().filter(|s| !s.is_empty()))
                            .unwrap_or("Pending");
                        ui.label(format!("{label} · {state}"));
                    }
                });
        });
    }
    if draft.comments.is_empty() && draft.body.is_empty() {
        draft.head.clone_from(&info.head_ref_oid);
    }
    let stale = draft.head != info.head_ref_oid;
    if stale {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "The branch changed. Review the latest diff.",
        );
        if ui
            .button("Keep summary and discard outdated line comments")
            .clicked()
        {
            draft.comments.clear();
            draft.head.clone_from(&info.head_ref_oid);
        }
    }
    let mut submit = false;
    if !draft.comments.is_empty() {
        ui.strong(format!("{} pending comments", draft.comments.len()));
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("pr-drafts")
            .max_height(130.)
            .show(ui, |ui| {
                for (i, item) in draft.comments.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{}:{}", item.path, item.line));
                            if ui.small_button("Remove").clicked() {
                                remove = Some(i);
                            }
                        });
                        ui.add(
                            theme::text_area(&mut item.body)
                                .char_limit(4096)
                                .desired_rows(2),
                        );
                    });
                }
            });
        if let Some(i) = remove {
            draft.comments.remove(i);
        }
    }
    ui.collapsing("Write a review", |ui| {
        egui::ComboBox::from_id_salt("git-review-kind")
            .selected_text(draft.kind.label())
            .show_ui(ui, |ui| {
                for kind in ReviewKind::ALL {
                    ui.selectable_value(&mut draft.kind, kind, kind.label());
                }
            });
        ui.add(
            theme::text_area(&mut draft.body)
                .hint_text("Review summary")
                .desired_rows(3)
                .char_limit(16_384),
        );
        if ui
            .add_enabled(
                available
                    && !stale
                    && draft
                        .comments
                        .iter()
                        .all(|item| !item.body.trim().is_empty())
                    && (draft.kind == ReviewKind::Approve || !draft.body.trim().is_empty()),
                icons::button(Icon::Commit, "Submit review…"),
            )
            .clicked()
        {
            submit = true;
        }
    });
    if draft.show_diff {
        if available && !stale {
            diff.review(ui, url, &mut draft.comments);
        } else {
            diff.ui(ui, ("git-pr-diff", url));
        }
    } else {
        egui::ScrollArea::vertical()
            .id_salt(("git-pr-conversation", url))
            .show(ui, |ui| {
                if !info.body.is_empty() {
                    ui.label(&info.body);
                }
                for entry in info.comments.iter().chain(info.reviews.iter()) {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(
                                entry
                                    .author
                                    .as_ref()
                                    .map_or("Unknown user", |author| author.login.as_str()),
                            )
                            .strong(),
                        );
                        if let Some(state) = &entry.state {
                            ui.weak(state);
                        }
                    });
                    ui.label(&entry.body);
                }
            });
    }
    submit.then(|| {
        Mutation::Review(Review {
            url: url.into(),
            body: draft.body.clone(),
            head: draft.head.clone(),
            comments: draft.comments.clone(),
            kind: draft.kind,
        })
    })
}
