mod api;
use super::{
    Workspace,
    appearance_settings::{background, receive},
};
use crate::theme::dialog;
pub(super) use api::Provider;
use api::{Account, Api, Diff, Draft, Output, Query, Row};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
};

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(default)]
pub(super) struct Saved {
    account: Account,
    accounts: Vec<Account>,
    drafts: Vec<Draft>,
    title: String,
    body: String,
    from: String,
    to: String,
    creation_key: String,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Page {
    #[default]
    Reviews,
    Create,
    CI,
    Accounts,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Level {
    #[default]
    Requests,
    Pipelines,
    Workflows,
    Jobs,
}
struct Pending {
    stop: Arc<AtomicBool>,
    rx: Receiver<io::Result<Output>>,
    query: Query,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
#[derive(Default)]
pub(super) struct Delivery {
    pub saved: Saved,
    pub open: bool,
    page: Page,
    level: Level,
    rows: Vec<Row>,
    diff: Option<Diff>,
    log: Option<String>,
    pending: Option<Pending>,
    confirm: Option<(String, Query)>,
    message: String,
    step: u32,
    stderr: bool,
    selected: Option<usize>,
    last: Option<Query>,
}
impl Delivery {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn stop(&mut self) {
        self.pending = None;
        self.message = "Stopped. Check the provider before resubmitting a write.".into();
    }
    fn reset(&mut self) {
        self.diff = None;
        self.log = None;
        self.rows.clear();
        self.confirm = None;
        self.selected = None;
        self.last = None;
        self.message.clear();
    }
    fn start(&mut self, root: std::path::PathBuf, ctx: &egui::Context, q: Query) {
        let account = self.saved.account.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let query = q.clone();
        self.message.clear();
        match background(ctx, move || {
            Api {
                root: &root,
                account: &account,
                cancel: &cancel,
                #[cfg(test)]
                mock: None,
            }
            .run(q)
            .map_err(io::Error::other)
        }) {
            Ok(rx) => self.pending = Some(Pending { rx, stop, query }),
            Err(e) => self.message = e.to_string(),
        }
    }
    fn poll(&mut self) -> bool {
        let Some(result) = self.pending.as_ref().and_then(|p| receive(&p.rx)) else {
            return false;
        };
        let pending = self.pending.take().unwrap();
        match result {
            Err(e) => self.message = format!("{e} Check remote state before retrying any write."),
            Ok(Output::Origin(provider, repo)) => {
                self.reset();
                let active = &mut self.saved.account;
                if active.provider == Provider::CircleCI {
                    let prefix = match provider {
                        Provider::GitHub => "gh",
                        Provider::Bitbucket => "bb",
                        _ => {
                            self.message =
                                "Enter the CircleCI project slug for this repository.".into();
                            return false;
                        }
                    };
                    active.repo = format!("{prefix}/{repo}");
                } else {
                    if active.provider != provider {
                        active.alias.clear();
                    }
                    active.provider = provider;
                    active.repo = repo;
                }
            }
            Ok(Output::Message(s)) => self.message = s,
            Ok(Output::Posted(s)) => {
                self.message = s;
                match &pending.query {
                    Query::Comment(_) => {
                        if let Some(i) = self.selected.take() {
                            self.saved.drafts.remove(i);
                        }
                    }
                    Query::Create { .. } => {
                        self.saved.title.clear();
                        self.saved.body.clear();
                    }
                    _ => (),
                }
            }
            Ok(Output::List(rows)) => {
                self.reset();
                self.level = match pending.query {
                    Query::Reviews => Level::Requests,
                    Query::Pipelines => Level::Pipelines,
                    Query::Workflows(_) => Level::Workflows,
                    _ => Level::Jobs,
                };
                self.last = Some(pending.query.clone());
                if rows.is_empty() {
                    self.message = "No matching results.".into();
                }
                self.rows = rows;
            }
            Ok(Output::Review(diff)) => {
                self.selected = None;
                self.diff = Some(diff);
            }
            Ok(Output::Log(mut log)) => {
                if let Some((end, _)) = log.char_indices().nth(64_000) {
                    log.truncate(end);
                    self.message = "Preview limited to 64,000 characters.".into();
                }
                self.log = Some(log);
            }
        }
        true
    }
    fn review(&mut self, ui: &mut egui::Ui, next: &mut Option<Query>) {
        let key = self.saved.account.key();
        let Some(diff) = &self.diff else {
            if ui.button("Load open requests").clicked() {
                *next = Some(Query::Reviews);
            }
            for d in self.saved.drafts.iter().filter(|d| d.key == key) {
                if ui
                    .button(format!("Draft · #{} · {}:{}", d.id, d.file, d.line))
                    .clicked()
                {
                    *next = Some(Query::Review(d.id.clone()));
                }
            }
            return;
        };
        let mut back = false;
        ui.horizontal_wrapped(|ui| {
            back = ui.button("Back to requests").clicked();
            ui.monospace(format!("#{} · {}", diff.id, diff.head));
            if ui.button("Approve…").clicked() {
                self.confirm = Some((
                    format!("Approve #{} at {}?", diff.id, diff.head),
                    Query::Approve(diff.id.clone(), diff.head.clone()),
                ));
            }
        });
        ui.weak("Select an added line to comment. Drafts are stored locally.");
        egui::ScrollArea::both()
            .id_salt(("diff", &diff.id))
            .max_height(240.)
            .show_rows(ui, 18., diff.lines.len(), |ui, range| {
                for line in &diff.lines[range] {
                    if let Some((file, old, n)) = &line.anchor {
                        if ui
                            .link(egui::RichText::new(format!("{n}  {}", line.text)).monospace())
                            .clicked()
                        {
                            let drafts = &mut self.saved.drafts;
                            self.selected = drafts.iter().position(|d| {
                                d.key == key
                                    && d.id == diff.id
                                    && d.file == *file
                                    && d.line == *n
                                    && d.head == diff.head
                            });
                            if self.selected.is_none() {
                                if drafts.len() < 24 {
                                    self.selected = Some(drafts.len());
                                    drafts.push(Draft {
                                        key: key.clone(),
                                        id: diff.id.clone(),
                                        head: diff.head.clone(),
                                        file: file.clone(),
                                        old: old.clone(),
                                        line: *n,
                                        body: String::new(),
                                    });
                                } else {
                                    self.message =
                                        "Discard or submit a draft to free a slot.".into();
                                }
                            }
                        }
                    } else {
                        ui.monospace(&line.text);
                    }
                }
            });
        ui.horizontal_wrapped(|ui| {
            for (i, d) in self
                .saved
                .drafts
                .iter()
                .enumerate()
                .filter(|(_, d)| d.key == key && d.id == diff.id)
            {
                if ui
                    .selectable_label(self.selected == Some(i), format!("{}:{}", d.file, d.line))
                    .clicked()
                {
                    self.selected = Some(i);
                }
            }
        });
        if let Some(i) = self.selected {
            let d = &mut self.saved.drafts[i];
            ui.add(
                egui::TextEdit::multiline(&mut d.body)
                    .desired_rows(3)
                    .char_limit(3000),
            );
            if d.head != diff.head {
                ui.label("Outdated draft. Copy the text to a newly reviewed line.");
            }
            if ui
                .add_enabled(
                    d.head == diff.head && !d.body.trim().is_empty(),
                    egui::Button::new("Post comment…"),
                )
                .clicked()
            {
                self.confirm = Some((
                    format!("Post on #{} at {}:{}?\n{}", d.id, d.file, d.line, d.body),
                    Query::Comment(d.clone()),
                ));
            }
            if ui.button("Discard draft").clicked() {
                self.saved.drafts.remove(i);
                self.selected = None;
            }
        }
        if back {
            self.diff = None;
            self.selected = None;
        }
    }
    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        next: &mut Option<Query>,
        clone: &mut Option<String>,
    ) {
        let p = self.saved.account.provider;
        let before = self.saved.account.key();
        ui.horizontal_wrapped(|ui| {
            for provider in [
                Provider::GitHub,
                Provider::GitLab,
                Provider::Bitbucket,
                Provider::CircleCI,
            ] {
                if ui
                    .selectable_label(p == provider, format!("{provider:?}"))
                    .clicked()
                    && p != provider
                {
                    let repo = if provider == Provider::CircleCI
                        && matches!(p, Provider::GitHub | Provider::Bitbucket)
                    {
                        format!(
                            "{}/{}",
                            if p == Provider::GitHub { "gh" } else { "bb" },
                            self.saved.account.repo
                        )
                    } else {
                        String::new()
                    };
                    self.saved.account = self
                        .saved
                        .accounts
                        .iter()
                        .find(|a| a.provider == provider)
                        .cloned()
                        .unwrap_or(Account {
                            provider,
                            repo,
                            alias: String::new(),
                        });
                    self.page = if provider == Provider::CircleCI {
                        Page::CI
                    } else {
                        Page::Reviews
                    };
                }
            }
            if ui.button("Use Git origin").clicked() {
                *next = Some(Query::Origin);
            }
        });
        let p = self.saved.account.provider;
        ui.horizontal_wrapped(|ui| {
            ui.label(if p == Provider::CircleCI {
                "Project slug"
            } else {
                "Repository"
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.saved.account.repo)
                    .hint_text(if p == Provider::CircleCI {
                        "gh/org/project"
                    } else {
                        "owner/project"
                    })
                    .char_limit(260),
            );
            ui.weak(self.saved.account.variable());
        });
        ui.horizontal_wrapped(|ui| {
            for (page, name) in [
                (Page::Reviews, "Review"),
                (Page::Create, "Create"),
                (Page::CI, "Pipelines"),
                (Page::Accounts, "Accounts & clone"),
            ] {
                if p == Provider::CircleCI && matches!(page, Page::Reviews | Page::Create) {
                    continue;
                }
                if ui.selectable_value(&mut self.page, page, name).changed() {
                    self.reset();
                }
            }
        });
        if before != self.saved.account.key() {
            self.reset();
        }
        ui.separator();
        match self.page {
            Page::Accounts => {
                ui.label("Use an environment token. Optional suffix WORK selects the corresponding _WORK account. Clear it for the default account.");
                ui.add(
                    egui::TextEdit::singleline(&mut self.saved.account.alias)
                        .hint_text("Account suffix")
                        .char_limit(32),
                );
                if p == Provider::Bitbucket {
                    ui.weak("Use a bearer token or email:API-token for Basic authentication.");
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Verify account").clicked() {
                        *next = Some(Query::Identify);
                    }
                    let a = &self.saved.account;
                    if ui
                        .add_enabled(
                            p.validate(&a.repo).is_ok()
                                && a.alias
                                    .bytes()
                                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                                && self.saved.accounts.len() < 16
                                && !self
                                    .saved
                                    .accounts
                                    .iter()
                                    .any(|entry| entry.key() == a.key()),
                            egui::Button::new("Remember account and project"),
                        )
                        .clicked()
                    {
                        self.saved.accounts.push(a.clone());
                    }
                });
                let mut forget = None;
                for (i, item) in self
                    .saved
                    .accounts
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.provider == p)
                {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(format!("{} · {}", item.repo, item.variable()))
                            .clicked()
                        {
                            self.saved.account = item.clone();
                        }
                        if ui.small_button("Forget").clicked() {
                            forget = Some(i);
                        }
                    });
                }
                if let Some(i) = forget {
                    let old = self.saved.accounts.remove(i);
                    if old.key() == self.saved.account.key() {
                        self.saved.account.alias.clear();
                    }
                }
                if p != Provider::CircleCI && ui.button("Clone via Git…").clicked() {
                    let repo = &self.saved.account.repo;
                    match p.validate(repo) {
                        Ok(()) => *clone = Some(format!("https://{}/{repo}.git", p.host())),
                        Err(e) => self.message = e,
                    }
                }
                ui.weak("Cloning uses Git’s own credentials.");
            }
            Page::Create => {
                let key = self.saved.account.key();
                let s = &mut self.saved;
                if s.creation_key != key && (!s.title.is_empty() || !s.body.is_empty()) {
                    ui.label(format!(
                        "An unfinished request belongs to {}.",
                        s.creation_key
                    ));
                    if ui.button("Discard previous request draft").clicked() {
                        s.title.clear();
                        s.body.clear();
                        s.from.clear();
                        s.to.clear();
                    }
                    return;
                }
                s.creation_key = key;
                for (title, value) in [
                    ("Pushed branch", &mut s.from),
                    ("Target branch", &mut s.to),
                    ("Title", &mut s.title),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(title);
                        ui.add(egui::TextEdit::singleline(value).char_limit(240));
                    });
                }
                ui.add(
                    egui::TextEdit::multiline(&mut s.body)
                        .hint_text("Description")
                        .desired_rows(5)
                        .char_limit(6000),
                );
                if ui
                    .add_enabled(
                        !s.title.trim().is_empty()
                            && !s.from.is_empty()
                            && !s.to.is_empty()
                            && s.to != s.from,
                        egui::Button::new("Create request…"),
                    )
                    .clicked()
                {
                    self.confirm = Some((
                        format!("Create {} → {}?\n{}\n{}", s.from, s.to, s.title, s.body),
                        Query::Create {
                            from: s.from.clone(),
                            to: s.to.clone(),
                            title: s.title.clone(),
                            body: s.body.clone(),
                        },
                    ));
                }
            }
            Page::Reviews => self.review(ui, next),
            Page::CI => {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Recent pipelines").clicked() {
                        *next = Some(Query::Pipelines);
                    }
                    if let Some(q) = &self.last
                        && ui.button("Refresh").clicked()
                    {
                        *next = Some(q.clone());
                    }
                    if p == Provider::CircleCI {
                        ui.label("Step");
                        ui.add(egui::DragValue::new(&mut self.step).range(0..=999));
                        ui.checkbox(&mut self.stderr, "stderr");
                    }
                });
            }
        }
        if self.diff.is_some() {
            return;
        }
        if let Some(log) = &self.log {
            let close = ui.button("Back to jobs").clicked();
            egui::ScrollArea::both().max_height(335.).show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(log.as_str()).monospace())
                        .extend()
                        .selectable(true),
                );
            });
            if close {
                self.log = None;
            }
            return;
        }
        egui::ScrollArea::vertical()
            .max_height(330.)
            .show(ui, |ui| {
                for row in &self.rows {
                    ui.horizontal_wrapped(|ui| {
                        let id = row.id.clone();
                        if self.level == Level::Jobs {
                            if ui.button("Log").clicked() {
                                *next = Some(Query::Log(row.clone(), self.step, self.stderr));
                            }
                            if row.failed && ui.button("Retry…").clicked() {
                                let scope = match p {
                                    Provider::CircleCI => "Rerun the workflow from failed jobs",
                                    Provider::Bitbucket => {
                                        "Start a new default pipeline at the same commit"
                                    }
                                    _ => "Retry the failed job",
                                };
                                self.confirm = Some((
                                    format!("{scope} for {} ({id})?", row.label),
                                    Query::Retry(row.clone()),
                                ));
                            }
                            ui.label(&row.label);
                        } else if ui
                            .link(format!(
                                "{id} · {} {}",
                                row.label,
                                row.revision.chars().take(8).collect::<String>()
                            ))
                            .clicked()
                        {
                            *next = Some(match self.level {
                                Level::Requests => Query::Review(id),
                                Level::Pipelines if p == Provider::CircleCI => Query::Workflows(id),
                                _ => Query::Jobs(id),
                            });
                        }
                    });
                }
            });
    }
}
impl Workspace {
    pub(super) fn open_delivery(&mut self, page: Page, provider: Option<Provider>) {
        let d = &mut self.delivery;
        if d.busy() {
            return;
        }
        if self.navigation_tools.restoring() {
            self.error = Some(
                "Loading project drafts. Open Code Review & CI again when startup finishes.".into(),
            );
            return;
        }
        d.reset();
        d.open = true;
        d.page = page;
        if let Some(p) = provider
            && d.saved.account.provider != p
        {
            let previous = &d.saved.account;
            let repo = if p == Provider::CircleCI
                && !previous.repo.is_empty()
                && matches!(previous.provider, Provider::GitHub | Provider::Bitbucket)
            {
                format!(
                    "{}/{}",
                    if previous.provider == Provider::GitHub {
                        "gh"
                    } else {
                        "bb"
                    },
                    previous.repo
                )
            } else {
                String::new()
            };
            d.saved.account = d
                .saved
                .accounts
                .iter()
                .find(|a| a.provider == p)
                .cloned()
                .unwrap_or(Account {
                    provider: p,
                    repo,
                    alias: String::new(),
                });
        }
        if d.saved.account.provider == Provider::CircleCI && page == Page::Reviews {
            d.page = Page::CI;
        }
        if d.saved.from.is_empty() {
            d.saved.from = self.git.branch().unwrap_or_default().into();
        }
        if d.saved.to.is_empty() {
            d.saved.to = "main".into();
        }
    }
    pub(super) fn delivery_ui(&mut self, ctx: &egui::Context) {
        let d = &mut self.delivery;
        if !d.open {
            return;
        }
        let mut next = None;
        let mut clone = None;
        let mut save = d.poll();
        let modal = dialog::show(ctx, egui::Id::new("delivery"), 780., |ui| {
            let close = dialog::header(ui, "Code Review & CI");
            if d.busy() {
                ui.spinner();
                if ui.button("Stop request").clicked() {
                    d.stop();
                }
            } else if let Some((question, q)) = &d.confirm {
                ui.strong(d.saved.account.key());
                egui::ScrollArea::vertical()
                    .max_height(280.)
                    .show(ui, |ui| {
                        ui.label(question);
                    });
                if ui.button("Confirm and send").clicked() {
                    next = Some(q.clone());
                }
                if ui.button("Cancel").clicked() || next.is_some() {
                    d.confirm = None;
                }
            } else {
                d.contents(ui, &mut next, &mut clone);
            }
            ui.label(&d.message);
            close
        });
        if modal.inner || modal.should_close() || clone.is_some() {
            if d.busy() {
                d.stop();
            }
            d.open = false;
            save = true;
            self.editor.focus();
        } else if let Some(q) = next {
            d.start(self.project.root.clone(), ctx, q);
        }
        if let Some(url) = clone {
            self.git.clone_from(url, ctx);
        }
        if save {
            self.save_navigation_state();
        }
    }
}
