use super::{TextEdit, edited_text, file_path};
use crate::{
    editor::{DraftFormat, Editor, batch::BatchImpact, check_source, read_source},
    history::line_changes,
};
use eframe::egui;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    sync::mpsc::{self, Receiver},
};

const MAX_FILES: usize = 96;
const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;

struct OpenSource {
    text: String,
    disk: Arc<Vec<u8>>,
    format: DraftFormat,
    dirty: bool,
}
struct Snapshot(BTreeMap<PathBuf, OpenSource>);

impl Snapshot {
    fn capture(editor: &Editor, edit: &Value) -> Result<Self, String> {
        let paths: HashSet<_> = if let Some(changes) = edit["documentChanges"].as_array() {
            changes
                .iter()
                .flat_map(|change| {
                    [
                        change["textDocument"]["uri"].as_str(),
                        change["uri"].as_str(),
                        change["oldUri"].as_str(),
                        change["newUri"].as_str(),
                    ]
                })
                .flatten()
                .filter_map(file_path)
                .collect()
        } else {
            edit["changes"]
                .as_object()
                .into_iter()
                .flat_map(|changes| changes.keys())
                .filter_map(|uri| file_path(uri))
                .collect()
        };
        if paths.len() > MAX_FILES {
            return Err("The refactoring touches more than 96 files.".into());
        }
        let mut bytes = 0;
        let mut documents = BTreeMap::new();
        for doc in editor
            .documents()
            .iter()
            .filter(|doc| paths.contains(&doc.path))
        {
            bytes += doc.text.len();
            if bytes > MAX_SOURCE_BYTES {
                return Err("The refactoring exceeds the 16 MiB source budget.".into());
            }
            documents.insert(
                doc.path.clone(),
                OpenSource {
                    text: doc.text.clone(),
                    disk: doc.disk_snapshot(),
                    format: doc.recovery_formats().1,
                    dirty: doc.has_unsaved_changes(),
                },
            );
        }
        Ok(Self(documents))
    }

    fn dirty(&self, path: &Path) -> bool {
        self.0.get(path).is_some_and(|doc| doc.dirty)
    }
}

pub(crate) fn needs_review(edit: &Value) -> bool {
    has_file_operations(edit)
        || edit["changes"]
            .as_object()
            .is_some_and(|files| files.len() > 1)
        || edit["documentChanges"]
            .as_array()
            .is_some_and(|files| files.len() > 1)
}

fn has_file_operations(edit: &Value) -> bool {
    edit["documentChanges"]
        .as_array()
        .is_some_and(|changes| changes.iter().any(|change| change.get("kind").is_some()))
}

#[derive(Clone)]
struct Source {
    format: DraftFormat,
    saved_len: usize,
    origin: Option<PathBuf>,
    bytes: Arc<[u8]>,
    permissions: Option<fs::Permissions>,
    text: String,
}

struct Entry {
    added: usize,
    removed: usize,
    blocked: Option<String>,
    original: Option<Source>,
    result: Option<Source>,
    resource: bool,
    include: bool,
    diff: Option<crate::git::ReviewPatch>,
}

pub(crate) struct Preview {
    files: BTreeMap<PathBuf, Entry>,
    resource: bool,
    selected: usize,
    bytes_read: usize,
}

pub(crate) enum Decision {
    Apply,
    Cancel,
}

impl Preview {
    pub(crate) fn changes_resources(&self) -> bool {
        self.files.values().any(|entry| entry.resource)
    }

    pub(crate) fn prepare(
        root: PathBuf,
        editor: &Editor,
        edit: &Value,
    ) -> Result<Receiver<Result<Self, String>>, String> {
        Self::prepare_checked(root, editor, edit, BTreeMap::new())
    }

    pub(crate) fn prepare_checked(
        root: PathBuf,
        editor: &Editor,
        edit: &Value,
        expected: BTreeMap<PathBuf, String>,
    ) -> Result<Receiver<Result<Self, String>>, String> {
        let snapshot = Snapshot::capture(editor, edit)?;
        let edit = edit.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("sill-refactoring-preview".into())
            .spawn(move || {
                let preview = Self::new(&root, &snapshot, &edit).and_then(|preview| {
                    for (path, text) in expected {
                        let current = preview
                            .files
                            .get(&path)
                            .and_then(|entry| entry.original.as_ref());
                        if current.is_none_or(|current| current.text != text) {
                            return Err(format!(
                                "The source changed while preparing the refactoring. Review {} and try again.",
                                path.display()
                            ));
                        }
                    }
                    Ok(preview)
                });
                let _ = sender.send(preview);
            })
            .map_err(|error| error.to_string())?;
        Ok(receiver)
    }

    fn new(root: &Path, editor: &Snapshot, edit: &Value) -> Result<Self, String> {
        let mut preview = Self {
            files: BTreeMap::new(),
            resource: has_file_operations(edit),
            selected: 0,
            bytes_read: 0,
        };
        if let Some(changes) = edit["documentChanges"].as_array() {
            for change in changes {
                match change["kind"].as_str() {
                    Some("create") => preview.create(root, editor, change)?,
                    Some("rename") => preview.rename(root, editor, change)?,
                    Some("delete") => preview.delete(root, editor, change)?,
                    Some(_) => {
                        return Err(
                            "The language server requested an unknown file operation.".into()
                        );
                    }
                    None => {
                        let path = target(root, &change["textDocument"]["uri"])?;
                        preview.edit(root, editor, path, &change["edits"])?;
                    }
                }
            }
        } else if let Some(changes) = edit["changes"].as_object() {
            for (uri, edits) in changes {
                let path = target(root, &Value::String(uri.clone()))?;
                preview.edit(root, editor, path, edits)?;
            }
        }
        preview.files.retain(|_, entry| {
            entry.resource
                || match (&entry.original, &entry.result) {
                    (Some(before), Some(after)) => before.text != after.text,
                    _ => false,
                }
        });
        for entry in preview.files.values_mut() {
            let before = entry.original.as_ref().map_or("", |s| s.text.as_str());
            let after = entry.result.as_ref().map_or("", |s| s.text.as_str());
            let changes = line_changes(before, after);
            if !changes.is_empty() {
                entry.diff = Some(review_patch(before, after, &changes));
            }
            for change in changes {
                entry.added += change.new.len();
                entry.removed += change.old.len();
            }
            if let Some(result) = &entry.result {
                if result
                    .permissions
                    .as_ref()
                    .is_some_and(fs::Permissions::readonly)
                {
                    entry.blocked = Some("Read-only file".into());
                } else if let Err(error) = result.format.check_size(&result.text) {
                    entry.blocked = Some(error.to_string());
                }
            }
        }
        Ok(preview)
    }

    fn entry(
        &mut self,
        root: &Path,
        editor: &Snapshot,
        path: PathBuf,
    ) -> Result<&mut Entry, String> {
        if !self.files.contains_key(&path) {
            if self.files.len() >= MAX_FILES {
                return Err("The refactoring touches more than 96 files.".into());
            }
            let original = match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() && checked_path(root, &path).is_ok() => {
                    let bytes = read_source(&path).map_err(|error| error.to_string())?;
                    let (saved, format) =
                        DraftFormat::decode(&bytes).map_err(|error| error.to_string())?;
                    let saved_len = saved.len();
                    let (text, format) = if let Some(doc) = editor.0.get(&path) {
                        if *doc.disk != bytes {
                            return Err(format!(
                                "{} changed on disk. Resolve the conflict and retry.",
                                path.display()
                            ));
                        }
                        (doc.text.clone(), doc.format)
                    } else {
                        (saved, format)
                    };
                    self.bytes_read += bytes.len().max(text.len());
                    if self.bytes_read > MAX_SOURCE_BYTES {
                        return Err("The refactoring exceeds the 16 MiB source budget.".into());
                    }
                    Some(Source {
                        format,
                        saved_len,
                        origin: Some(path.clone()),
                        bytes: bytes.into(),
                        permissions: Some(meta.permissions()),
                        text,
                    })
                }
                Ok(_) => return Err(format!("Choose a regular project file: {}", path.display())),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.to_string()),
            };
            self.files.insert(
                path.clone(),
                Entry {
                    added: 0,
                    removed: 0,
                    blocked: None,
                    result: original.clone(),
                    original,
                    resource: false,
                    include: true,
                    diff: None,
                },
            );
        }
        Ok(self.files.get_mut(&path).expect("refactoring path"))
    }

    fn edit(
        &mut self,
        root: &Path,
        editor: &Snapshot,
        path: PathBuf,
        edits: &Value,
    ) -> Result<(), String> {
        let edits: Vec<TextEdit> = serde_json::from_value(edits.clone())
            .map_err(|_| "Invalid language-server text edit.")?;
        let source = self
            .entry(root, editor, path)?
            .result
            .as_mut()
            .ok_or("The file to edit does not exist.")?;
        let text = edited_text(&source.text, &edits)
            .ok_or("The language server returned invalid or overlapping text edits.")?;
        check_source(text.as_bytes()).map_err(|error| error.to_string())?;
        source.text = text;
        Ok(())
    }

    fn create(&mut self, root: &Path, editor: &Snapshot, change: &Value) -> Result<(), String> {
        let path = target(root, &change["uri"])?;
        let entry = self.entry(root, editor, path.clone())?;
        if entry.result.is_some() {
            if change["options"]["overwrite"] != true && change["options"]["ignoreIfExists"] == true
            {
                return Ok(());
            }
            return Err(format!("A file already exists at {}.", path.display()));
        }
        entry.result = Some(Source {
            format: DraftFormat::default(),
            saved_len: 0,
            origin: None,
            bytes: Arc::from([]),
            permissions: None,
            text: String::new(),
        });
        entry.resource = true;
        Ok(())
    }

    fn rename(&mut self, root: &Path, editor: &Snapshot, change: &Value) -> Result<(), String> {
        let from = target(root, &change["oldUri"])?;
        let to = target(root, &change["newUri"])?;
        if from == to {
            return Ok(());
        }
        if self.entry(root, editor, to.clone())?.result.is_some() {
            if change["options"]["overwrite"] != true && change["options"]["ignoreIfExists"] == true
            {
                return Ok(());
            }
            return Err(format!("A file already exists at {}.", to.display()));
        }
        let entry = self.entry(root, editor, from.clone())?;
        if editor.dirty(&from) {
            return Err(format!("Save {} before moving it.", from.display()));
        }
        let source = entry
            .result
            .take()
            .ok_or("The file to move does not exist.")?;
        entry.resource = true;
        let entry = self.entry(root, editor, to)?;
        entry.resource = true;
        entry.result = Some(source);
        Ok(())
    }

    fn delete(&mut self, root: &Path, editor: &Snapshot, change: &Value) -> Result<(), String> {
        let path = target(root, &change["uri"])?;
        let entry = self.entry(root, editor, path.clone())?;
        if entry.result.is_none() {
            if change["options"]["ignoreIfNotExists"] == true {
                return Ok(());
            }
            return Err(format!("{} no longer exists.", path.display()));
        }
        if editor.dirty(&path) {
            return Err(format!("Save {} before removing it.", path.display()));
        }
        entry.result = None;
        entry.resource = true;
        Ok(())
    }

    fn impact(&self, editor: &Editor) -> BatchImpact {
        editor.batch_impact(
            self.files
                .iter()
                .filter(|(_, entry)| entry.include)
                .filter_map(|(path, entry)| {
                    let result = entry.result.as_ref()?;
                    let original = entry
                        .original
                        .as_ref()
                        .map_or(result.saved_len, |s| s.text.len());
                    Some((
                        path.as_path(),
                        original,
                        result.saved_len,
                        result.text.len(),
                    ))
                }),
        )
    }

    pub(crate) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        editor: &Editor,
        root: &Path,
        allow_selection: bool,
    ) -> Option<Decision> {
        if self.files.is_empty() {
            ui.label("The language server proposed no changes.");
        }
        if self.resource {
            ui.label("File operations apply together. Batch undo covers text only.");
        }
        let mut selected = self.selected;
        let selectable = allow_selection && !self.resource;
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!(
                "{} of {} files",
                self.files.values().filter(|e| e.include).count(),
                self.files.len()
            ));
            if selectable {
                for (caption, value) in [("Include all", true), ("Exclude all", false)] {
                    if ui.small_button(caption).clicked() {
                        for entry in self.files.values_mut() {
                            entry.include = value;
                        }
                    }
                }
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("refactoring-files")
            .max_height(136.)
            .show(ui, |ui| {
                for (index, (path, entry)) in self.files.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        if selectable {
                            ui.checkbox(&mut entry.include, "")
                                .on_hover_text("Include this file");
                        }
                        let prefix = match (&entry.original, &entry.result) {
                            (None, Some(_)) => "+ ",
                            (Some(_), None) => "− ",
                            _ => "",
                        };
                        if ui
                            .selectable_label(
                                selected == index,
                                format!("{prefix}{}", label(root, path)),
                            )
                            .clicked()
                        {
                            selected = index;
                        }
                    });
                }
            });
        let mut allowed = self.impact(editor).review(ui);
        let mut added = 0;
        let mut removed = 0;
        for (path, entry) in self.files.iter().filter(|(_, e)| e.include) {
            added += entry.added;
            removed += entry.removed;
            if let Some(reason) = &entry.blocked {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("{} · {reason}. Resolve and retry.", label(root, path)),
                );
                allowed = false;
            }
        }
        ui.label(format!("Lines: +{added} −{removed}"));
        let mut decision = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    allowed && self.files.values().any(|entry| entry.include),
                    egui::Button::new("Apply changes"),
                )
                .clicked()
            {
                decision = Some(Decision::Apply);
            }
            if ui.button("Cancel").clicked() {
                decision = Some(Decision::Cancel);
            }
        });
        ui.separator();
        self.selected = selected;
        if let Some((path, entry)) = self.files.iter().nth(selected)
            && let Some(diff) = &entry.diff
        {
            if entry.added + entry.removed > 500 {
                ui.weak("Showing the first 500 changed lines. Counts include the entire file.");
            }
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 240.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| diff.ui(ui, ("refactoring", path)),
            );
        }
        decision
    }

    pub(crate) fn apply(self, root: &Path, editor: &mut Editor) -> Result<usize, String> {
        self.impact(editor).check().map_err(|e| e.to_string())?;
        let mut selected = BTreeMap::new();
        for (path, entry) in self.files.into_iter().filter(|(_, entry)| entry.include) {
            checked_path(root, &path)?;
            if let Some(reason) = &entry.blocked {
                return Err(format!("{} · {reason}. Resolve and retry.", path.display()));
            }
            if let Some(source) = &entry.original {
                if fs::metadata(&path).is_ok_and(|m| m.permissions().readonly()) {
                    return Err(format!(
                        "{} is read-only. Resolve and retry.",
                        path.display()
                    ));
                }
                if editor.documents().iter().any(|doc| {
                    doc.path == path
                        && (doc.disk_snapshot().as_slice() != source.bytes.as_ref()
                            || doc.recovery_formats().1 != source.format)
                }) {
                    return Err(format!(
                        "{} changed. Request the refactoring again.",
                        path.display()
                    ));
                }
            }
            let disk_matches = match &entry.original {
                Some(original) => {
                    read_source(&path)
                        .is_ok_and(|bytes| bytes.as_slice() == original.bytes.as_ref())
                        && editor
                            .code_source(&path)
                            .is_ok_and(|text| text == original.text)
                }
                None => fs::symlink_metadata(&path)
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
            };
            if !disk_matches || (entry.resource && editor.resource_is_dirty(&path)) {
                return Err(format!(
                    "{} changed after preview. Request the refactoring again.",
                    path.display()
                ));
            }
            selected.insert(path, entry);
        }
        if self.resource {
            install_files(&selected)?;
            let destinations: BTreeMap<_, _> = selected
                .iter()
                .filter(|(_, entry)| entry.resource)
                .filter_map(|(path, entry)| {
                    Some((entry.result.as_ref()?.origin.clone()?, path.clone()))
                })
                .collect();
            let removed: Vec<_> = selected
                .iter()
                .filter(|(path, entry)| {
                    entry.resource && entry.original.is_some() && !destinations.contains_key(*path)
                })
                .map(|(path, _)| path.clone())
                .collect();
            editor.reconcile_resources(&destinations, &removed);
        }
        let changed: Vec<_> = selected
            .iter()
            .filter(|(_, entry)| entry.result.is_some())
            .map(|(path, _)| path.clone())
            .collect();
        let count = editor
            .stage_changes(root, changed, |path, _| {
                Ok(selected[path]
                    .result
                    .as_ref()
                    .expect("existing result")
                    .text
                    .clone())
            })
            .map_err(|error| {
                if self.resource {
                    format!("File operations were applied. Couldn’t stage text edits: {error}")
                } else {
                    error.to_string()
                }
            })?;
        Ok(count + selected.values().filter(|entry| entry.resource).count())
    }
}

fn target(root: &Path, uri: &Value) -> Result<PathBuf, String> {
    let path = uri
        .as_str()
        .and_then(file_path)
        .ok_or("Refactorings require local file paths.")?;
    checked_path(root, &path)?;
    Ok(path)
}

fn checked_path(root: &Path, path: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "Refactoring path is outside the project.")?;
    if relative.as_os_str().is_empty() || relative.components().any(|component| {
        !matches!(component, std::path::Component::Normal(name) if name != ".git" && name != ".sill")
    }) {
        return Err("Choose a regular project file.".into());
    }
    let parent = path.parent().ok_or("Missing parent folder.")?;
    if parent.canonicalize().as_deref().ok() != Some(parent) {
        return Err(format!(
            "The parent folder must exist inside the project: {}",
            parent.display()
        ));
    }
    if fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_file()) {
        return Err(format!("Choose a regular project file: {}", path.display()));
    }
    Ok(())
}

fn install_files(files: &BTreeMap<PathBuf, Entry>) -> Result<(), String> {
    let mut backups = Vec::new();
    let mut pending = Vec::new();
    let mut installed = Vec::new();
    for (path, entry) in files.iter().filter(|(_, entry)| entry.resource) {
        let parent = path.parent().expect("checked parent");
        if let Some(source) = &entry.result {
            let mut output =
                tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
            output
                .write_all(&source.bytes)
                .map_err(|error| error.to_string())?;
            if let Some(permissions) = &source.permissions {
                output
                    .as_file()
                    .set_permissions(permissions.clone())
                    .map_err(|error| error.to_string())?;
            }
            output
                .as_file()
                .sync_all()
                .map_err(|error| error.to_string())?;
            pending.push((path, output, source.bytes.clone()));
        }
        if entry.original.is_some() {
            let directory = tempfile::Builder::new()
                .prefix(".sill-refactor-")
                .tempdir_in(parent)
                .map_err(|error| error.to_string())?;
            backups.push((path, directory));
        }
    }
    let mut saved = 0;
    let result = (|| -> io::Result<()> {
        for (path, backup) in &backups {
            let original = files[*path].original.as_ref().expect("backup source");
            if read_source(path)?.as_slice() != original.bytes.as_ref() {
                return Err(io::Error::other(format!(
                    "{} changed on disk",
                    path.display()
                )));
            }
            fs::rename(path, backup.path().join("original"))?;
            saved += 1;
        }
        for (path, output, bytes) in pending {
            output
                .persist_noclobber(path)
                .map_err(|error| error.error)?;
            installed.push((path, bytes));
        }
        Ok(())
    })();
    if let Err(error) = result {
        for (path, bytes) in installed {
            if read_source(path).is_ok_and(|actual| actual.as_slice() == bytes.as_ref()) {
                let _ = fs::remove_file(path);
            }
        }
        let mut recovery = Vec::new();
        for (path, backup) in backups.into_iter().take(saved).rev() {
            if fs::hard_link(backup.path().join("original"), path).is_err() {
                recovery.push(format!(
                    "{} at {}",
                    path.display(),
                    backup.keep().join("original").display()
                ));
            }
        }
        let details = if recovery.is_empty() {
            String::new()
        } else {
            format!(" Recover original files: {}.", recovery.join(", "))
        };
        return Err(format!("Couldn’t apply file operations. {error}.{details}"));
    }
    Ok(())
}

fn label(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

// Build the bounded view in the preview worker, reusing the changes used for counts.
fn review_patch(
    before: &str,
    after: &str,
    changes: &[crate::history::LineChange],
) -> crate::git::ReviewPatch {
    use std::fmt::Write as _;
    let old: Vec<_> = before.split_inclusive('\n').collect();
    let new: Vec<_> = after.split_inclusive('\n').collect();
    let mut patch = String::new();
    let mut remaining = 500;
    'hunks: for change in changes {
        if remaining == 0 {
            break;
        }
        let _ = writeln!(
            patch,
            "@@ -{},{} +{},{} @@",
            change.old.start + 1,
            change.old.len(),
            change.new.start + 1,
            change.new.len()
        );
        for (prefix, lines) in [
            ('-', &old[change.old.clone()]),
            ('+', &new[change.new.clone()]),
        ] {
            for line in lines {
                if remaining == 0 {
                    break 'hunks;
                }
                remaining -= 1;
                patch.push(prefix);
                let mut chars = line.trim_end_matches(['\r', '\n']).chars();
                patch.extend(chars.by_ref().take(500));
                if chars.next().is_some() {
                    patch.push('…');
                }
                patch.push('\n');
                if !line.ends_with('\n') {
                    patch.push_str("\\ No newline at end of file\n");
                }
            }
        }
    }
    crate::git::ReviewPatch::new(patch)
}

pub(crate) fn review_lines(before: &str, after: &str) -> Vec<(bool, String)> {
    let changes = line_changes(before, after);
    let old: Vec<_> = before.lines().collect();
    let new: Vec<_> = after.lines().collect();
    changes
        .into_iter()
        .flat_map(|change| {
            old.get(change.old)
                .unwrap_or_default()
                .iter()
                .map(|line| (false, *line))
                .chain(
                    new.get(change.new)
                        .unwrap_or_default()
                        .iter()
                        .map(|line| (true, *line)),
                )
        })
        .take(500)
        .map(|(added, line)| (added, line.chars().take(500).collect()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::file_uri;
    use serde_json::json;

    #[test]
    fn previews_then_moves_and_creates_without_saving_text_edits() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let from = root.join("old.txt");
        let to = root.join("new.txt");
        let created = root.join("created.txt");
        fs::write(&from, "old\n")?;
        let mut editor = Editor::default();
        editor.open(&from)?;
        let edit = json!({"documentChanges": [
            {"kind": "rename", "oldUri": file_uri(&from), "newUri": file_uri(&to)},
            {"kind": "create", "uri": file_uri(&created)},
            {"textDocument": {"uri": file_uri(&to)}, "edits": [{
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
                "newText": "new"
            }]}
        ]});
        let preview =
            Preview::new(&root, &Snapshot::capture(&editor, &edit).unwrap(), &edit).unwrap();
        assert!(from.is_file() && !to.exists() && !created.exists());
        preview.apply(&root, &mut editor).unwrap();
        assert!(!from.exists() && created.is_file());
        assert_eq!(fs::read_to_string(&to)?, "old\n");
        assert_eq!(editor.active_path(), Some(to.as_path()));
        assert_eq!(editor.active_document().unwrap().text, "new\n");
        Ok(())
    }

    #[test]
    fn multi_file_actions_require_review_and_recheck_permissions() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let files = [root.join("first.txt"), root.join("second.txt")];
        let mut editor = Editor::default();
        for path in &files {
            fs::write(path, "before")?;
        }
        let changes = files
            .iter()
            .map(|path| {
                json!({
                    "textDocument": {"uri":file_uri(path)}, "edits":[{
                        "range":{"start":{"line":0,"character":0},"end":{"line":0,"character":6}},
                        "newText":"after"
                    }]
                })
            })
            .collect::<Vec<_>>();
        let edit = json!({"documentChanges":changes});
        assert!(needs_review(&edit));
        assert!(needs_review(&json!({"changes":{"a":[],"b":[]}})));
        assert!(!needs_review(&json!({"changes":{"a":[]}})));
        let preview =
            Preview::new(&root, &Snapshot::capture(&editor, &edit).unwrap(), &edit).unwrap();
        let diff = preview.files[&files[0]].diff.as_ref().unwrap();
        assert!(diff.text().contains("@@ -1,1 +1,1 @@\n-before\n"));
        assert!(diff.text().contains("+after\n"));
        let original = fs::metadata(&files[1])?.permissions();
        let mut permissions = original.clone();
        permissions.set_readonly(true);
        fs::set_permissions(&files[1], permissions)?;
        let result = preview.apply(&root, &mut editor);
        fs::set_permissions(&files[1], original)?;
        assert!(result.unwrap_err().contains("read-only"));
        assert!(editor.documents().is_empty());
        assert_eq!(fs::read_to_string(&files[0])?, "before");
        Ok(())
    }

    #[test]
    fn stale_disk_change_stops_all_file_operations() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let from = root.join("old.txt");
        let to = root.join("new.txt");
        fs::write(&from, "before")?;
        let mut editor = Editor::default();
        let edit = json!({"documentChanges": [{"kind": "rename", "oldUri": file_uri(&from), "newUri": file_uri(&to)}]});
        let preview =
            Preview::new(&root, &Snapshot::capture(&editor, &edit).unwrap(), &edit).unwrap();
        fs::write(&from, "external")?;
        assert!(preview.apply(&root, &mut editor).is_err());
        assert_eq!(fs::read_to_string(&from)?, "external");
        assert!(!to.exists());
        Ok(())
    }
}
