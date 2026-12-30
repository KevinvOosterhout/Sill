use super::repository::Entry;
use super::{
    ChangeKind, Mutation, Repository, Selection, context_item, context_menu, open_file_button,
    stage_button, status_description,
};
use crate::{
    icons::{self, Icon},
    theme,
    tool_window::{ROW_HEIGHT, RowDetail, RowMarker, labeled_row},
};
use eframe::egui::{self, RichText};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const GROUPS: [(ChangeKind, &str, bool); 4] = [
    (ChangeKind::Conflict, "Conflicts", false),
    (ChangeKind::Staged, "Staged", false),
    (ChangeKind::Working, "Unstaged", false),
    (ChangeKind::Working, "Unversioned Files", true),
];

#[derive(Default)]
pub(super) struct FileSelection {
    files: HashSet<Selection>,
    anchor: Option<Selection>,
}

#[derive(Default)]
pub(super) struct ChangedFiles {
    pub selection: Option<Selection>,
    pub action: Option<Mutation>,
    pub open: Option<PathBuf>,
    pub rollback: Option<PathBuf>,
    pub review: bool,
}

impl FileSelection {
    pub fn retain(&mut self, repo: &Repository) {
        if self.files.is_empty() && self.anchor.is_none() {
            return;
        }
        let included: HashSet<_> = repo
            .entries
            .iter()
            .flat_map(|entry| {
                [
                    ChangeKind::Staged,
                    ChangeKind::Working,
                    ChangeKind::Conflict,
                ]
                .into_iter()
                .filter(|&kind| entry.includes(kind))
                .map(|kind| (entry.path.as_path(), kind))
            })
            .collect();
        let present = |sel: &Selection| included.contains(&(sel.path.as_path(), sel.kind));
        self.files.retain(present);
        if self.anchor.as_ref().is_some_and(|sel| !present(sel)) {
            self.anchor = None;
        }
    }

    fn set(&mut self, selection: Selection, toggle: bool) {
        self.anchor = Some(selection.clone());
        if !toggle {
            self.files.clear();
        }
        if !self.files.remove(&selection) {
            self.files.insert(selection);
        }
    }

    fn batch(&self, kind: ChangeKind) -> Option<Mutation> {
        let paths: Vec<_> = self
            .files
            .iter()
            .filter(|sel| sel.kind == kind)
            .map(|sel| sel.path.clone())
            .collect();
        (!paths.is_empty()).then_some(match kind {
            ChangeKind::Working => Mutation::StageSelected(paths),
            ChangeKind::Staged => Mutation::UnstageSelected(paths),
            ChangeKind::Conflict => return None,
        })
    }

    pub fn toolbar(
        &self,
        ui: &mut egui::Ui,
        repo: &Repository,
        available: bool,
        saved: bool,
    ) -> Option<Mutation> {
        let mut action = None;
        let clean_index = !repo.contains_kind(ChangeKind::Conflict);
        if icons::toolbar(
            ui,
            available && saved && clean_index && repo.contains_kind(ChangeKind::Working),
            Icon::StageAll,
            "Stage All",
        )
        .clicked()
        {
            action = Some(Mutation::StageAll);
        }
        if icons::toolbar(
            ui,
            available
                && clean_index
                && repo.operation.is_none()
                && repo.contains_kind(ChangeKind::Staged),
            Icon::UnstageAll,
            "Unstage All",
        )
        .clicked()
        {
            action = Some(Mutation::UnstageAll);
        }
        for (kind, icon, label) in [
            (ChangeKind::Working, Icon::Plus, "Stage Selected"),
            (ChangeKind::Staged, Icon::Minus, "Unstage Selected"),
        ] {
            let has_selection = self.files.iter().any(|sel| sel.kind == kind);
            let enabled = available && has_selection && (kind == ChangeKind::Staged || saved);
            if icons::toolbar(ui, enabled, icon, label).clicked() {
                action = self.batch(kind);
            }
        }
        action
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        repo: &Repository,
        active: Option<&Selection>,
        available: bool,
        dirty: impl Fn(&Path) -> bool,
    ) -> ChangedFiles {
        let mut result = ChangedFiles {
            selection: active.cloned(),
            ..ChangedFiles::default()
        };
        if repo.entries.is_empty() {
            ui.weak("Working tree is clean.");
        }
        for (kind, title, untracked) in GROUPS {
            let entries = repo
                .entries
                .iter()
                .filter(|entry| entry.includes(kind) && (entry.status(kind) == b'?') == untracked);
            let count = entries.clone().count();
            if count == 0 {
                continue;
            }
            let group =
                egui::CollapsingHeader::new(RichText::new(format!("{title}  {count}")).strong())
                    .id_salt(title)
                    .default_open(true)
                    .show_unindented(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (index, entry) in entries.clone().enumerate() {
                            let selection = Selection {
                                path: entry.path.clone(),
                                kind,
                            };
                            let selected = if self.files.is_empty() {
                                active == Some(&selection)
                            } else {
                                self.files.contains(&selection)
                            };
                            let can_stage =
                                available && (kind == ChangeKind::Staged || !dirty(&entry.path));
                            let (row, action) = file_row(ui, entry, kind, selected, can_stage);
                            if let Some(action) = action {
                                result.action = Some(action);
                            }
                            if row.clicked() {
                                let modifiers = ui.input(|input| input.modifiers);
                                self.select_row(&selection, entries.clone(), index, modifiers);
                                result.selection = Some(selection.clone());
                            } else if row.secondary_clicked() {
                                if !selected {
                                    self.set(selection.clone(), false);
                                }
                                result.selection = Some(selection.clone());
                            }
                            result.review |= row.double_clicked();
                            context_menu(&row, |ui| {
                                self.file_menu(
                                    ui,
                                    repo,
                                    &selection,
                                    available,
                                    &dirty,
                                    &mut result,
                                );
                            });
                        }
                    });
            if kind != ChangeKind::Conflict {
                context_menu(&group.header_response, |ui| {
                    let staged = kind == ChangeKind::Staged;
                    let (label, icon) = if staged {
                        ("Unstage All", Icon::UnstageAll)
                    } else {
                        ("Stage Group", Icon::StageAll)
                    };
                    let enabled = available
                        && if staged {
                            repo.operation.is_none() && !repo.contains_kind(ChangeKind::Conflict)
                        } else {
                            entries.clone().all(|entry| !dirty(&entry.path))
                        };
                    if ui
                        .add_enabled(enabled, icons::button(icon, label))
                        .clicked()
                    {
                        result.action = Some(if staged {
                            Mutation::UnstageAll
                        } else {
                            Mutation::StageSelected(
                                entries.clone().map(|entry| entry.path.clone()).collect(),
                            )
                        });
                        ui.close();
                    }
                });
            }
        }
        result
    }

    fn select_row<'a>(
        &mut self,
        selection: &Selection,
        entries: impl Iterator<Item = &'a Entry> + Clone,
        index: usize,
        modifiers: egui::Modifiers,
    ) {
        let anchor = self
            .anchor
            .as_ref()
            .filter(|anchor| modifiers.shift && anchor.kind == selection.kind);
        if let Some(anchor) =
            anchor.and_then(|anchor| entries.clone().position(|entry| entry.path == anchor.path))
        {
            if !modifiers.command {
                self.files.clear();
            }
            self.files.extend(
                entries
                    .skip(anchor.min(index))
                    .take(anchor.abs_diff(index) + 1)
                    .map(|entry| Selection {
                        path: entry.path.clone(),
                        kind: selection.kind,
                    }),
            );
        } else {
            self.set(selection.clone(), modifiers.command);
        }
    }

    fn file_menu(
        &self,
        ui: &mut egui::Ui,
        repo: &Repository,
        selection: &Selection,
        available: bool,
        dirty: &dyn Fn(&Path) -> bool,
        result: &mut ChangedFiles,
    ) {
        let kind = selection.kind;
        let path = &selection.path;
        if context_item(ui, true, Icon::Diff, "Show Diff") {
            result.selection = Some(selection.clone());
            result.review = true;
        }
        let absolute_path = repo.root.join(path);
        if let Some(path) = open_file_button(ui, &absolute_path) {
            result.open = Some(path);
            ui.close();
        }
        ui.separator();
        if let Some(mutation) = stage_button(ui, selection, available, dirty(path)) {
            result.action = Some(mutation);
            ui.close();
        }
        if kind != ChangeKind::Conflict {
            let (label, icon) = if kind == ChangeKind::Staged {
                ("Unstage Selected", Icon::Minus)
            } else {
                ("Stage Selected", Icon::Plus)
            };
            let mut matching = self.files.iter().filter(|sel| sel.kind == kind);
            if matching.clone().count() > 1 {
                let enabled = available
                    && (kind == ChangeKind::Staged || matching.all(|sel| !dirty(&sel.path)));
                if context_item(ui, enabled, icon, label) {
                    result.action = self.batch(kind);
                }
            }
            let tracked = repo
                .entries
                .iter()
                .any(|entry| entry.path == *path && entry.status(ChangeKind::Working) != b'?');
            let rollback_enabled =
                available && !dirty(path) && repo.head.is_some() && repo.operation.is_none();
            if tracked && context_item(ui, rollback_enabled, Icon::Undo, "Roll Back File…") {
                result.rollback = Some(path.clone());
            }
        }
        ui.separator();
        if context_item(ui, true, Icon::Copy, "Copy Path") {
            ui.ctx()
                .copy_text(absolute_path.to_string_lossy().into_owned());
        }
        if context_item(ui, true, Icon::Copy, "Copy Repository-Relative Path") {
            ui.ctx().copy_text(path.to_string_lossy().into_owned());
        }
    }
}

fn file_row(
    ui: &mut egui::Ui,
    entry: &Entry,
    kind: ChangeKind,
    selected: bool,
    can_stage: bool,
) -> (egui::Response, Option<Mutation>) {
    let path = entry.path.to_string_lossy();
    let name = entry
        .path
        .file_name()
        .map_or_else(|| path.clone(), |name| name.to_string_lossy());
    let directory = entry
        .path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(|parent| parent.to_string_lossy());
    let code = entry.status(kind);
    let glyph = char::from(code).to_string();
    let (label, color) = status_description(code, theme::colors(ui.ctx()));
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), ROW_HEIGHT),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().interact_size.y = ROW_HEIGHT;
            let action = match kind {
                ChangeKind::Conflict => None,
                ChangeKind::Staged => {
                    icons::toolbar(ui, can_stage, Icon::Minus, &format!("Unstage {path}"))
                        .clicked()
                        .then(|| Mutation::Unstage(entry.path.clone()))
                }
                ChangeKind::Working => {
                    icons::toolbar(ui, can_stage, Icon::Plus, &format!("Stage {path}"))
                        .on_disabled_hover_text(
                            "Save pending edits or wait for the Git task to finish.",
                        )
                        .clicked()
                        .then(|| Mutation::Stage(entry.path.clone()))
                }
            };
            let row = labeled_row(
                ui,
                (kind, &entry.path),
                &name,
                selected,
                Some(RowMarker::Status {
                    glyph: &glyph,
                    label,
                    color,
                }),
                directory.as_deref().map(RowDetail::Trailing),
            )
            .on_hover_text(path.as_ref());
            (row, action)
        },
    )
    .inner
}
