use super::{
    Action, Dialog, Dock, JobResult, Workspace, error_notice, input, path_label, project_form,
    project_modal,
};
use crate::theme::{self, dialog};
use crate::{
    editor::{MAX_FILE_BYTES, read_source_text},
    history::Comparison,
    project::{
        EntryChange, EntryOperation, EntryStamp, change_entry, create_text_file, entry_destination,
    },
};
use eframe::egui;
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
};

fn inline_actions(ui: &mut egui::Ui, label: &str, enabled: bool, enter: bool) -> (bool, bool) {
    ui.horizontal_wrapped(|ui| {
        let cancel =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let submit =
            ui.add_enabled(enabled, egui::Button::new(label)).clicked() || enabled && enter;
        (submit && !cancel, cancel || ui.button("Cancel").clicked())
    })
    .inner
}

pub(super) struct ManageEntry {
    path: PathBuf,
    operation: EntryOperation,
    stamp: EntryStamp,
    destination: String,
    focus: bool,
}

pub(super) struct NewText {
    scratch: bool,
    kind: usize,
    name: String,
    contents: String,
    previous_template: Option<String>,
    template_error: Option<String>,
    focus: bool,
    save_template: bool,
    kind_action: Action,
    loading: Option<std::sync::mpsc::Receiver<io::Result<Option<String>>>>,
    submit: bool,
}

impl NewText {
    fn load(&mut self, ctx: &egui::Context, root: &Path) {
        let root = root.to_owned();
        let template = &TEMPLATES[self.kind];
        self.contents = template.text.into();
        self.previous_template = None;
        self.template_error = None;
        self.submit = false;
        self.loading = super::super::appearance_settings::background(ctx, move || {
            read_template(&root, template)
        })
        .map_err(|e| self.template_error = Some(e.to_string()))
        .ok();
    }
}

pub(super) struct ScratchFiles {
    paths: Vec<PathBuf>,
    filter: String,
    focus: bool,
}

pub(super) struct CompareInput {
    path: PathBuf,
    source: String,
    target: String,
    clipboard: bool,
    focus: bool,
}

pub(super) struct Checkpoint {
    path: PathBuf,
    name: String,
    focus: bool,
}

struct Template {
    label: &'static str,
    extension: &'static str,
    text: &'static str,
}

const STARTERS: &[(&str, &str, &str)] = &[
    (
        "Dockerfile",
        "Dockerfile",
        "FROM alpine:3.22\nWORKDIR /app\nCOPY . .\nCMD [\"sh\"]\n",
    ),
    (
        "Docker Compose File",
        "compose.yaml",
        "services:\n  app:\n    build: .\n    working_dir: /app\n    volumes:\n      - .:/app\n",
    ),
    (
        "Dev Container Config",
        ".devcontainer/devcontainer.json",
        "{\n  \"name\": \"Development\",\n  \"image\": \"mcr.microsoft.com/devcontainers/base:ubuntu\"\n}\n",
    ),
    (
        "GitHub Workflow",
        ".github/workflows/ci.yml",
        "name: CI\non: [push, pull_request]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: make test\n",
    ),
    (
        "GitLab CI",
        ".gitlab-ci.yml",
        "test:\n  stage: test\n  script:\n    - make test\n",
    ),
    (
        "Bitbucket Pipelines",
        "bitbucket-pipelines.yml",
        "pipelines:\n  default:\n    - step:\n        name: Test\n        script:\n          - make test\n",
    ),
    (
        "CircleCI Config",
        ".circleci/config.yml",
        "version: 2.1\njobs:\n  test:\n    docker:\n      - image: cimg/base:stable\n    steps:\n      - checkout\n      - run: make test\nworkflows:\n  ci:\n    jobs:\n      - test\n",
    ),
    (
        "package.json",
        "package.json",
        "{\n  \"name\": \"app\",\n  \"private\": true,\n  \"scripts\": { \"test\": \"node --test\" }\n}\n",
    ),
    (
        "tsconfig.json",
        "tsconfig.json",
        "{\n  \"compilerOptions\": { \"strict\": true, \"target\": \"ES2022\", \"module\": \"NodeNext\" },\n  \"include\": [\"src\"]\n}\n",
    ),
    (
        "EditorConfig File",
        ".editorconfig",
        "root = true\n\n[*]\ncharset = utf-8\nend_of_line = lf\ninsert_final_newline = true\nindent_style = space\nindent_size = 4\n",
    ),
    (
        "Cargo Crate",
        "my_crate/Cargo.toml",
        "[package]\nname = \"my_crate\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    ),
    (
        "Python Subproject",
        "my_project/pyproject.toml",
        "[project]\nname = \"my-project\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\ndependencies = []\n",
    ),
    (
        "Jupyter Notebook",
        "notebook.ipynb",
        "{\n  \"cells\": [],\n  \"metadata\": {},\n  \"nbformat\": 4,\n  \"nbformat_minor\": 5\n}\n",
    ),
    (
        "OpenAPI Specification",
        "openapi.yaml",
        "openapi: 3.0.3\ninfo:\n  title: API\n  version: 1.0.0\npaths: {}\n",
    ),
];
fn starter(action: Action) -> Option<(&'static str, &'static str, &'static str)> {
    let Action::NewTemplate(key) = action else {
        return None;
    };
    STARTERS.iter().copied().find(|(_, path, _)| *path == key)
}

fn create_starter(
    root: &Path,
    relative: &Path,
    text: &str,
    crate_project: bool,
) -> io::Result<PathBuf> {
    use std::path::Component;
    let allowed = |c: Component<'_>| matches!(c, Component::Normal(n) if !n.eq_ignore_ascii_case(".git") && !n.eq_ignore_ascii_case(".sill"));
    if relative.as_os_str().is_empty() || !relative.components().all(allowed) {
        return Err(io::Error::other("Choose a project-relative file name."));
    }
    let folder = relative.parent().unwrap();
    let ancestors = if crate_project {
        if folder.as_os_str().is_empty() || relative.file_name().unwrap() != "Cargo.toml" {
            return Err(io::Error::other(
                "Choose a new crate folder ending in /Cargo.toml.",
            ));
        }
        folder.parent().unwrap()
    } else {
        folder
    };
    let mut parent = root.to_owned();
    for component in ancestors.components() {
        parent.push(component);
        match fs::create_dir(&parent) {
            Ok(()) => {}
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && parent.canonicalize()? == parent
                    && parent.is_dir() => {}
            Err(e) => return Err(e),
        }
    }
    if !crate_project {
        return create_text_file(root, relative, text);
    }

    let target = root.join(folder);
    let populate = |dir: &Path| -> io::Result<()> {
        create_text_file(dir, Path::new("Cargo.toml"), text)?;
        fs::create_dir(dir.join("src"))?;
        create_text_file(dir, Path::new("src/lib.rs"), "//! Library entry point.\n")?;
        Ok(())
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let temp = tempfile::tempdir_in(parent)?;
        let staged = temp.path().canonicalize()?;
        populate(&staged)?;
        crate::project::rename_exclusive(&staged, &target)?;
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        fs::create_dir(&target)?;
        populate(&target).map_err(|e| {
            io::Error::other(format!(
                "{e}. Review the partially created folder {} before retrying.",
                target.display()
            ))
        })?;
    }
    Ok(target.join("Cargo.toml"))
}

const TEMPLATES: &[Template] = &[
    Template {
        label: "Plain text",
        extension: "txt",
        text: "",
    },
    Template {
        label: "Python",
        extension: "py",
        text: "def main():\n    pass\n\n\nif __name__ == \"__main__\":\n    main()\n",
    },
    Template {
        label: "Rust",
        extension: "rs",
        text: "fn main() {\n    \n}\n",
    },
    Template {
        label: "JavaScript",
        extension: "js",
        text: "export function main() {\n  \n}\n",
    },
    Template {
        label: "TypeScript",
        extension: "ts",
        text: "export function main(): void {\n  \n}\n",
    },
    Template {
        label: "Vue",
        extension: "vue",
        text: "<script setup lang=\"ts\">\n</script>\n\n<template>\n  <div></div>\n</template>\n",
    },
    Template {
        label: "CSS",
        extension: "css",
        text: "",
    },
    Template {
        label: "Markdown",
        extension: "md",
        text: "# Title\n",
    },
    Template {
        label: "JSON",
        extension: "json",
        text: "{\n  \n}\n",
    },
    Template {
        label: "HTTP request",
        extension: "http",
        text: "GET https://example.com/ HTTP/1.1\nAccept: application/json\n",
    },
    Template {
        label: "JSX",
        extension: "jsx",
        text: "export default function Component() {\n  return <div />;\n}\n",
    },
    Template {
        label: "TSX",
        extension: "tsx",
        text: "export default function Component() {\n  return <div />;\n}\n",
    },
    Template {
        label: "HTML",
        extension: "html",
        text: "<!doctype html>\n<html lang=\"en\">\n<head>\n  <meta charset=\"utf-8\">\n  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n  <title>Document</title>\n</head>\n<body>\n</body>\n</html>\n",
    },
];

impl Workspace {
    pub(super) fn managed_path(&self) -> Option<&Path> {
        self.tree
            .selected_path()
            .or_else(|| self.editor.active_path())
            .filter(|path| *path != self.project.root && path.starts_with(&self.project.root))
    }

    pub(in crate::workspace) fn review_move(
        &mut self,
        source: PathBuf,
        folder: PathBuf,
        ctx: &egui::Context,
    ) {
        let Some(name) = source.file_name() else {
            return;
        };
        let Ok(parent) = folder.strip_prefix(&self.project.root) else {
            return;
        };
        let destination = parent.join(name);
        let Some(destination) = destination.to_str() else {
            self.error = Some("The destination cannot be displayed. Choose a UTF-8 path.".into());
            return;
        };
        self.manage_project_entry(source, EntryOperation::Move, ctx);
        if let Some(Dialog::Manage(dialog)) = &mut self.project_tools.dialog
            && dialog.operation == EntryOperation::Move
        {
            dialog.destination = destination.to_owned();
        }
    }

    pub(crate) fn manage_project_entry(
        &mut self,
        path: PathBuf,
        operation: EntryOperation,
        ctx: &egui::Context,
    ) {
        if self.project_tools.busy() {
            return;
        }
        let stamp = EntryStamp::read(&self.project.root, &path);
        let Some(stamp) = self.record_error("Couldn’t open project entry", stamp) else {
            return;
        };
        let dirty = self.editor.has_dirty_under(&path);
        if dirty {
            self.error = Some("Save affected editor tabs before managing this entry.".into());
            return;
        }
        let relative = path.strip_prefix(&self.project.root).unwrap_or(&path);
        let destination = match operation {
            EntryOperation::Rename => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            EntryOperation::Move => relative.to_string_lossy().into_owned(),
            EntryOperation::Duplicate => copy_name(relative).to_string_lossy().into_owned(),
            EntryOperation::Trash => String::new(),
        };
        self.project_tools.dialog = Some(Dialog::Manage(ManageEntry {
            path,
            operation,
            stamp,
            destination,
            focus: true,
        }));
        ctx.request_repaint();
    }

    pub(in crate::workspace) fn tree_name_input(&mut self, ui: &mut egui::Ui) -> bool {
        if let Some(super::super::NewEntry {
            choose_kind: false, ..
        }) = &self.new_entry
        {
            let mut entry = self.new_entry.take().unwrap();
            let parent = entry
                .parent
                .strip_prefix(&self.project.root)
                .unwrap_or(&entry.parent);
            let folder = if parent.as_os_str().is_empty() {
                self.project.name.clone()
            } else {
                parent.display().to_string()
            };
            ui.add(egui::Label::new(format!("Create in {folder}")).truncate())
                .on_hover_text(&folder);
            let hint = if entry.directory {
                "New folder name"
            } else {
                "New file name"
            };
            let (_, enter) = input(ui, &mut entry.path, hint, &mut entry.focus);
            error_notice(ui, entry.error.as_deref());
            let (submit, cancel) =
                inline_actions(ui, "Create", !entry.path.trim().is_empty(), enter);
            if submit {
                let root = self.project.root.clone();
                let result =
                    self.project_tools.start_job(
                        ui.ctx(),
                        move || match super::super::create_entry(
                            &root,
                            &entry.parent,
                            Path::new(entry.path.trim()),
                            entry.directory,
                        ) {
                            Ok(path) if entry.directory => Ok(JobResult::Changed {
                                path: path.clone(),
                                change: EntryChange::Created(path),
                            }),
                            Ok(path) => Ok(JobResult::Open {
                                path,
                                project_file: true,
                                warning: None,
                            }),
                            Err(error) => {
                                entry.focus = true;
                                entry.error = Some(error.to_string());
                                Ok(JobResult::RetryCreate(entry))
                            }
                        },
                    );
                self.record_error("Couldn’t start file creation", result);
            } else if cancel {
                self.tree.focus_tree();
            } else {
                self.new_entry = Some(entry);
                self.inline_creation = true;
            }
            return true;
        }
        if !matches!(&self.project_tools.dialog, Some(Dialog::Manage(dialog)) if dialog.operation == EntryOperation::Rename)
        {
            return false;
        }
        let Some(Dialog::Manage(mut dialog)) = self.project_tools.dialog.take() else {
            unreachable!()
        };
        path_label(ui, &dialog.path);
        let (_, enter) = input(ui, &mut dialog.destination, "New name", &mut dialog.focus);
        let (submit, cancel) =
            inline_actions(ui, "Rename", !dialog.destination.trim().is_empty(), enter);
        if submit {
            self.commit_management(ui.ctx(), dialog);
        } else if cancel {
            self.tree.focus_tree();
        } else {
            self.project_tools.dialog = Some(Dialog::Manage(dialog));
            self.project_tools.inline_rename = true;
        }
        true
    }

    pub(super) fn manage_entry_ui(
        &mut self,
        ctx: &egui::Context,
        mut dialog: ManageEntry,
    ) -> Option<Dialog> {
        let mut confirm = false;
        let close = project_form(ctx, "manage-entry", dialog.operation.label(), 460.0, |ui| {
            path_label(ui, &dialog.path);
            let mut enter = false;
            if dialog.operation == EntryOperation::Trash {
                ui.label("The entry will be moved to a recoverable Trash location.");
            } else {
                let hint = if dialog.operation == EntryOperation::Rename {
                    "New name"
                } else {
                    "Destination path relative to the project"
                };
                (_, enter) = input(ui, &mut dialog.destination, hint, &mut dialog.focus);
            }
            let enabled =
                dialog.operation == EntryOperation::Trash || !dialog.destination.trim().is_empty();
            dialog::footer(ui, |ui| {
                confirm = theme::primary_action(ui, enabled, dialog.operation.label()).clicked()
                    || enabled && enter;
                ui.add(theme::action_button("Cancel")).clicked()
            })
        });
        if !confirm {
            return (!close).then_some(Dialog::Manage(dialog));
        }
        self.commit_management(ctx, dialog);
        None
    }

    fn commit_management(&mut self, ctx: &egui::Context, dialog: ManageEntry) {
        if self.editor.has_dirty_under(&dialog.path) {
            self.error = Some("Save affected tabs before moving this entry.".into());
            return;
        }
        let root = self.project.root.clone();
        if dialog.operation != EntryOperation::Duplicate
            && let Some(other) = crate::app::other_project_for_entry(ctx, &root, &dialog.path)
        {
            self.error = Some(format!(
                "This entry is shared with another project. Save your edits and close the project at {} before retrying.",
                other.display()
            ));
            return;
        }
        if matches!(
            dialog.operation,
            EntryOperation::Rename | EntryOperation::Move
        ) && self.editor.active_path() == Some(dialog.path.as_path())
            && EntryStamp::read(&root, &dialog.path).is_ok_and(|stamp| stamp == dialog.stamp)
            && let Ok(destination) = entry_destination(
                &root,
                &dialog.path,
                dialog.operation,
                Path::new(dialog.destination.trim()),
            )
            && fs::symlink_metadata(&destination)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            && self
                .intelligence
                .request_file_move(&self.editor, &dialog.path, &destination)
        {
            return;
        }
        let result = self.project_tools.start_job(ctx, move || {
            let change = change_entry(
                &root,
                &dialog.path,
                dialog.operation,
                &dialog.stamp,
                Path::new(dialog.destination.trim()),
            )?;
            Ok(JobResult::Changed {
                path: dialog.path,
                change,
            })
        });
        self.record_error("Couldn’t start file operation", result);
    }

    pub(super) fn finish_project_job(&mut self, result: JobResult) {
        match result {
            JobResult::RetryCreate(entry) => {
                self.new_entry = Some(entry);
                self.inline_creation = self.show_project;
            }
            JobResult::Changed { path, change } => {
                let destination = match change {
                    EntryChange::Moved(destination) => {
                        self.editor.relocate_paths(&path, &destination);
                        Some(destination)
                    }
                    EntryChange::Created(destination) => Some(destination),
                    EntryChange::Trashed(location) => {
                        self.editor.remove_clean_paths(&path);
                        if let Some(location) = location {
                            self.error = Some(format!(
                                "Moved to Sill Trash. Recover from {}.",
                                location.display()
                            ));
                        }
                        None
                    }
                };
                self.tree.refresh();
                if let Some(destination) = destination {
                    self.tree.reveal(&self.project.root, &destination);
                }
                self.git.refresh();
                self.editor.invalidate_diff();
            }
            JobResult::Open {
                path,
                project_file,
                warning,
            } => {
                if project_file {
                    self.tree.refresh();
                    self.tree.reveal(&self.project.root, &path);
                    self.git.refresh();
                }
                let result = self.editor.open(&path);
                if self
                    .record_error("Couldn’t open the new file", result)
                    .is_some()
                    && let Some(warning) = warning
                {
                    self.error = Some(warning);
                }
            }
            JobResult::Compared(comparison) => {
                self.project_tools.dialog = Some(Dialog::Compare(comparison))
            }
            JobResult::ScratchFiles(paths) => {
                self.project_tools.dialog = Some(Dialog::Scratches(ScratchFiles {
                    paths,
                    filter: String::new(),
                    focus: true,
                }));
            }
            JobResult::Notice(message) => {
                if !message.is_empty() {
                    self.error = Some(message);
                }
            }
        }
    }

    pub(super) fn open_new_text(&mut self, action: Action, ctx: &egui::Context) {
        let scratch = action == Action::Scratch;
        let selection = scratch
            .then(|| self.editor.selected_text())
            .flatten()
            .map(str::to_owned);
        let extension = match action {
            Action::Scratch => self.editor.active_path().and_then(Path::extension),
            Action::NewTemplate("package") => Some(std::ffi::OsStr::new("py")),
            Action::NewTemplate("module") => Some(std::ffi::OsStr::new("rs")),
            Action::NewTemplate(ext) => Some(std::ffi::OsStr::new(ext)),
            Action::NewStylesheet => Some(std::ffi::OsStr::new("css")),
            _ => None,
        };
        let kind = extension
            .and_then(|ext| {
                TEMPLATES
                    .iter()
                    .position(|template| ext.eq_ignore_ascii_case(template.extension))
            })
            .unwrap_or_default();
        let mut name = if scratch {
            String::from("scratch")
        } else {
            self.tree
                .creation_parent(&self.project.root)
                .strip_prefix(&self.project.root)
                .ok()
                .filter(|path| !path.as_os_str().is_empty())
                .map_or_else(String::new, |path| format!("{}/", path.display()))
        };
        if scratch {
            name.push('.');
            name.push_str(TEMPLATES[kind].extension);
        }
        let mut dialog = NewText {
            scratch,
            kind,
            name,
            previous_template: None,
            template_error: None,
            contents: selection.unwrap_or_default(),
            focus: true,
            save_template: false,
            kind_action: action,
            loading: None,
            submit: false,
        };
        match action {
            a if starter(a).is_some() => {
                let (_, path, text) = starter(a).unwrap();
                dialog.name = path.into();
                dialog.contents = text.into();
            }
            Action::Scratch => (),
            Action::NewTemplate("package") => {
                dialog.contents = "\"\"\"Package documentation.\"\"\"\n".into()
            }
            Action::NewTemplate("module") => dialog.contents = "//! Module documentation.\n".into(),
            _ => dialog.load(ctx, &self.project.root),
        }
        self.project_tools.dialog = Some(Dialog::New(dialog));
    }

    pub(super) fn open_scratch_list(&mut self, ctx: &egui::Context) {
        let root = self.project.root.clone();
        let result = self.project_tools.start_job(ctx, move || {
            let folder = scratch_directory(&root)?;
            let listing = match fs::read_dir(folder) {
                Ok(listing) => listing,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(JobResult::ScratchFiles(Vec::new()));
                }
                Err(error) => return Err(error),
            };
            let mut paths = Vec::new();
            for entry in listing.take(1000) {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    paths.push(entry.path());
                }
            }
            paths.sort_unstable();
            Ok(JobResult::ScratchFiles(paths))
        });
        self.record_error("Couldn’t open scratches", result);
    }

    pub(super) fn scratch_list_ui(
        &mut self,
        ctx: &egui::Context,
        mut dialog: ScratchFiles,
    ) -> Option<Dialog> {
        let mut selected = None;
        let close = project_modal(ctx, "scratch-list", "Scratch Files", 440.0, |ui| {
            let (_, enter) = input(
                ui,
                &mut dialog.filter,
                "Filter scratch files",
                &mut dialog.focus,
            );
            let filter = dialog.filter.trim().to_lowercase();
            egui::ScrollArea::vertical()
                .max_height(280.0)
                .show(ui, |ui| {
                    let mut first = true;
                    for path in &dialog.paths {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if name.to_lowercase().contains(&filter) {
                            if ui.button(name).clicked() || (enter && first) {
                                selected = Some(path.clone());
                            }
                            first = false;
                        }
                    }
                    if first {
                        ui.label("No matching scratch files.");
                    }
                });
        });
        if let Some(path) = selected {
            let result = self.editor.open(&path);
            self.record_error("Couldn’t open scratch", result);
            return None;
        }
        (!close).then_some(Dialog::Scratches(dialog))
    }

    pub(super) fn new_text_ui(
        &mut self,
        ctx: &egui::Context,
        mut dialog: NewText,
    ) -> Option<Dialog> {
        if let Some(result) = dialog
            .loading
            .as_ref()
            .and_then(super::super::appearance_settings::receive)
        {
            dialog.loading = None;
            match result {
                Ok(Some(text)) => {
                    dialog.contents.clone_from(&text);
                    dialog.previous_template = Some(text);
                }
                Ok(None) => (),
                Err(error) => {
                    dialog.template_error = Some(error.to_string());
                    dialog.save_template = false;
                    dialog.submit = false;
                }
            }
        }
        let package = dialog.kind_action == Action::NewTemplate("package");
        let module = dialog.kind_action == Action::NewTemplate("module");
        let mut create = false;
        let preset = starter(dialog.kind_action);
        let title = if let Some((title, _, _)) = preset {
            title
        } else if package {
            "New Python Package"
        } else if module {
            "New Rust Module"
        } else if dialog.scratch {
            "New Scratch File"
        } else {
            "New File from Template"
        };
        let close = project_form(ctx, "new-text", title, 540.0, |ui| {
            let previous = dialog.kind;
            if let Some((_, key, _)) = preset {
                ui.label(if key.ends_with("Cargo.toml") {
                    "Creates the manifest and src/lib.rs in a new crate directory."
                } else {
                    "Missing project folders will be created. Existing files are preserved."
                });
            } else if package {
                ui.label("Create a new directory containing __init__.py.");
            } else if module {
                ui.label("Create a .rs file. Declare it with mod in the parent module.");
            } else {
                egui::ComboBox::from_id_salt("new-text-language")
                    .selected_text(TEMPLATES[dialog.kind].label)
                    .show_ui(ui, |ui| {
                        for (index, template) in TEMPLATES.iter().enumerate() {
                            ui.selectable_value(&mut dialog.kind, index, template.label);
                        }
                    });
            }
            if previous != dialog.kind {
                let template = &TEMPLATES[dialog.kind];
                if !dialog.scratch {
                    dialog.load(ctx, &self.project.root);
                }
                if Path::new(&dialog.name).extension()
                    == Some(std::ffi::OsStr::new(TEMPLATES[previous].extension))
                {
                    dialog.name = Path::new(&dialog.name)
                        .with_extension(template.extension)
                        .to_string_lossy()
                        .into_owned();
                }
            }
            let (_, enter) = input(
                ui,
                &mut dialog.name,
                if package {
                    "Package name or relative path"
                } else {
                    "File name or relative path"
                },
                &mut dialog.focus,
            );
            if dialog.loading.is_some() {
                ui.spinner();
            }
            let label = ui.label("File contents");
            egui::ScrollArea::vertical()
                .id_salt("template-contents")
                .max_height(dialog::remaining_height(ui, 95.0).clamp(75.0, 205.0))
                .show(ui, |ui| {
                    ui.add_enabled(
                        dialog.loading.is_none(),
                        theme::text_area(&mut dialog.contents)
                            .desired_rows(7)
                            .char_limit(MAX_FILE_BYTES)
                            .code_editor(),
                    )
                    .labelled_by(label.id);
                });
            if preset.is_none() && !dialog.scratch && !package && !module {
                ui.add_enabled(
                    dialog.template_error.is_none(),
                    egui::Checkbox::new(
                        &mut dialog.save_template,
                        "Save as the project template for this file type",
                    ),
                );
            }
            error_notice(ui, dialog.template_error.as_deref());
            dialog::footer(ui, |ui| {
                let name = dialog.name.trim();
                let enabled = !name.is_empty() && !name.ends_with(['/', std::path::MAIN_SEPARATOR]);
                dialog.submit |= enabled && enter;
                create = theme::primary_action(ui, enabled && dialog.loading.is_none(), "Create")
                    .clicked()
                    || enabled && dialog.submit && dialog.loading.is_none();
                ui.add(theme::action_button("Cancel")).clicked()
            })
        });
        if create {
            let root = self.project.root.clone();
            let result = self.project_tools.start_job(ctx, move || {
                let template = &TEMPLATES[dialog.kind];
                let mut relative = PathBuf::from(dialog.name.trim());
                if let Some((_, key, _)) = preset {
                    let path = create_starter(
                        &root,
                        &relative,
                        &dialog.contents,
                        key.ends_with("Cargo.toml"),
                    )?;
                    return Ok(JobResult::Open {
                        path,
                        project_file: true,
                        warning: None,
                    });
                }
                if package {
                    let path = crate::project::create_package(&root, &relative, &dialog.contents)?;
                    return Ok(JobResult::Open {
                        path,
                        project_file: true,
                        warning: None,
                    });
                }
                if module && relative.extension().is_some_and(|ext| ext != "rs") {
                    return Err(io::Error::other("Choose a Rust module name or .rs file."));
                }
                if relative.extension().is_none() {
                    relative.set_extension(template.extension);
                }
                if dialog.scratch {
                    let path = create_scratch(&root, &relative, &dialog.contents)?;
                    return Ok(JobResult::Open {
                        path,
                        project_file: false,
                        warning: None,
                    });
                }

                let path = create_text_file(&root, &relative, &dialog.contents)?;
                let warning = if dialog.save_template {
                    save_template(
                        &root,
                        template,
                        &dialog.contents,
                        dialog.previous_template.as_deref(),
                    )
                    .err()
                    .map(|error| format!("Couldn’t save the project template. {error}"))
                } else {
                    None
                };
                Ok(JobResult::Open {
                    path,
                    project_file: true,
                    warning,
                })
            });
            self.record_error("Couldn’t start file creation", result);
            return None;
        }
        (!close).then_some(Dialog::New(dialog))
    }

    pub(super) fn select_in_ui(&mut self, ctx: &egui::Context, path: PathBuf) -> Option<Dialog> {
        let mut target = None;
        let close = project_modal(ctx, "select-in", "Select In", 360.0, |ui| {
            path_label(ui, &path);
            for name in [
                "Project",
                "System file manager",
                "Terminal in containing folder",
                "Associated application",
            ] {
                if ui
                    .add_enabled_ui(
                        name != "Project" || path.starts_with(&self.project.root),
                        |ui| ui.add_sized([ui.available_width(), 28.0], egui::Button::new(name)),
                    )
                    .inner
                    .clicked()
                {
                    target = Some(name);
                }
            }
        });
        match target {
            Some("Project") => {
                self.show_project = true;
                self.language_tools.hide_cargo();
                self.tree.reveal(&self.project.root, &path);
            }
            Some("Terminal in containing folder") => {
                let parent = path.parent().unwrap_or(&self.project.root).to_path_buf();
                self.open_terminal_in_folder(parent, ctx);
            }
            Some(target) => self.open_in_system(path, target == "System file manager", ctx),
            None if !close => return Some(Dialog::Select(path)),
            None => (),
        }
        None
    }

    pub(in crate::workspace) fn open_terminal_in_folder(
        &mut self,
        folder: PathBuf,
        ctx: &egui::Context,
    ) {
        let result = self.terminal.new_tab(folder, None, ctx);
        if self
            .record_error("Couldn’t open terminal", result)
            .is_some()
        {
            self.show_dock(Dock::Terminal);
        }
    }

    pub(in crate::workspace) fn open_in_system(
        &mut self,
        path: PathBuf,
        reveal: bool,
        ctx: &egui::Context,
    ) {
        let result = self.project_tools.start_job(ctx, move || {
            open_system(&path, reveal)?;
            Ok(JobResult::Notice(String::new()))
        });
        self.record_error("Couldn’t open item", result);
    }

    pub(super) fn open_comparison(&mut self, action: Action, ctx: &egui::Context) {
        let Some(document) = self.editor.active_document() else {
            return;
        };
        let path = document.path.clone();
        let source = document.text.clone();
        if action == Action::CompareSaved {
            let previous = document.saved_text().to_owned();
            let result = self.project_tools.start_job(ctx, move || {
                Ok(JobResult::Compared(Comparison::new(
                    "Saved revision",
                    previous,
                    path,
                    source,
                )))
            });
            self.record_error("Couldn’t start comparison", result);
        } else {
            self.project_tools.dialog = Some(Dialog::CompareInput(CompareInput {
                path,
                source,
                target: String::new(),
                clipboard: action == Action::CompareClipboard,
                focus: true,
            }));
        }
    }

    pub(super) fn compare_input_ui(
        &mut self,
        ctx: &egui::Context,
        mut dialog: CompareInput,
    ) -> Option<Dialog> {
        let mut compare = false;
        let title = if dialog.clipboard {
            "Compare with Clipboard"
        } else {
            "Compare with File"
        };
        let close = project_form(ctx, "compare-source", title, 490.0, |ui| {
            let enter = if dialog.clipboard {
                let label = ui.label("Clipboard text");
                egui::ScrollArea::vertical()
                    .id_salt("clipboard-text")
                    .max_height(dialog::remaining_height(ui, 55.0).clamp(80.0, 220.0))
                    .show(ui, |ui| {
                        let response = ui
                            .add(
                                theme::text_area(&mut dialog.target)
                                    .desired_rows(6)
                                    .desired_width(f32::INFINITY)
                                    .char_limit(MAX_FILE_BYTES),
                            )
                            .labelled_by(label.id);
                        if !ui.is_sizing_pass() && std::mem::take(&mut dialog.focus) {
                            response.request_focus();
                            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                        }
                    });
                false
            } else {
                input(
                    ui,
                    &mut dialog.target,
                    "Project-relative file path",
                    &mut dialog.focus,
                )
                .1
            };
            dialog::footer(ui, |ui| {
                let enabled = dialog.clipboard || !dialog.target.trim().is_empty();
                compare =
                    theme::primary_action(ui, enabled, "Compare").clicked() || enabled && enter;
                ui.add(theme::action_button("Cancel")).clicked()
            })
        });
        if compare {
            let root = self.project.root.clone();
            let open = (!dialog.clipboard)
                .then(|| {
                    let target = root.join(dialog.target.trim());
                    self.editor
                        .documents()
                        .iter()
                        .find(|doc| doc.path == target)
                        .map(|doc| doc.text.clone())
                })
                .flatten();
            let result = self.project_tools.start_job(ctx, move || {
                let (title, old) = if dialog.clipboard {
                    ("Clipboard".to_owned(), dialog.target)
                } else {
                    let target = root.join(dialog.target.trim()).canonicalize()?;
                    if !target.starts_with(&root) {
                        return Err(io::Error::other("Choose a file inside this project."));
                    }
                    let old = match open {
                        Some(text) => text,
                        None => read_source_text(&target)?,
                    };
                    (
                        target
                            .strip_prefix(&root)
                            .unwrap_or(&target)
                            .display()
                            .to_string(),
                        old,
                    )
                };
                if old.len() > MAX_FILE_BYTES {
                    return Err(io::Error::other(
                        "The comparison source exceeds the editor size limit.",
                    ));
                }
                Ok(JobResult::Compared(Comparison::new(
                    title,
                    old,
                    dialog.path,
                    dialog.source,
                )))
            });
            self.record_error("Couldn’t start comparison", result);
            return None;
        }
        (!close).then_some(Dialog::CompareInput(dialog))
    }

    pub(super) fn comparison_ui(
        &mut self,
        ctx: &egui::Context,
        mut comparison: Comparison,
    ) -> Option<Dialog> {
        let mut jump = None;
        let close = project_modal(ctx, "comparison", "Compare Changes", 880.0, |ui| {
            ui.set_height((ctx.content_rect().height() * 0.62).clamp(170.0, 480.0));
            jump = comparison.ui(ui);
        });
        if let Some(line) = jump {
            self.jump_project_line(comparison.path(), line + 1, 1);
            return None;
        }
        (!close).then_some(Dialog::Compare(comparison))
    }

    pub(super) fn open_checkpoint(&mut self) {
        if let Some(path) = self.editor.active_path() {
            self.project_tools.dialog = Some(Dialog::Checkpoint(Checkpoint {
                path: path.to_owned(),
                name: String::new(),
                focus: true,
            }));
        }
    }

    pub(super) fn checkpoint_ui(
        &mut self,
        ctx: &egui::Context,
        mut dialog: Checkpoint,
    ) -> Option<Dialog> {
        let mut save = false;
        let close = project_form(
            ctx,
            "local-checkpoint",
            "Local History Checkpoint",
            420.0,
            |ui| {
                path_label(ui, &dialog.path);
                let (_, enter) = input(ui, &mut dialog.name, "Checkpoint label", &mut dialog.focus);
                dialog::footer(ui, |ui| {
                    let enabled = !dialog.name.trim().is_empty();
                    save = theme::primary_action(ui, enabled, "Save Checkpoint").clicked()
                        || enabled && enter;
                    ui.add(theme::action_button("Cancel")).clicked()
                })
            },
        );
        if save {
            let text = self
                .editor
                .documents()
                .iter()
                .find(|doc| doc.path == dialog.path)
                .map(|doc| doc.text.clone());
            if let Some(text) = text {
                let writer = self.history.checkpoint_writer(
                    &dialog.path,
                    text,
                    dialog.name.trim().to_owned(),
                );
                if let Some(writer) =
                    self.record_error("Couldn’t prepare Local History checkpoint", writer)
                {
                    let result = self.project_tools.start_job(ctx, move || {
                        writer()?;
                        Ok(JobResult::Notice(String::new()))
                    });
                    self.record_error("Couldn’t start Local History checkpoint", result);
                }
            }
            return None;
        }
        (!close).then_some(Dialog::Checkpoint(dialog))
    }
}

fn copy_name(relative: &Path) -> PathBuf {
    let stem = relative.file_stem().unwrap_or_default().to_string_lossy();
    let name = relative.extension().map_or_else(
        || format!("{stem} copy"),
        |ext| format!("{stem} copy.{}", ext.to_string_lossy()),
    );
    relative.with_file_name(name)
}

pub(in crate::workspace) fn file_template_choices()
-> impl Iterator<Item = (&'static str, &'static str)> {
    TEMPLATES
        .iter()
        .map(|template| (template.extension, template.label))
}

pub(in crate::workspace) fn load_file_template(
    root: &Path,
    extension: &str,
) -> io::Result<Option<String>> {
    let template = TEMPLATES
        .iter()
        .find(|template| template.extension == extension)
        .ok_or_else(|| io::Error::other("Choose a supported file template type."))?;
    read_template(root, template)
}

pub(in crate::workspace) fn write_file_template(
    root: &Path,
    extension: &str,
    contents: &str,
    previous: Option<&str>,
) -> io::Result<()> {
    let template = TEMPLATES
        .iter()
        .find(|template| template.extension == extension)
        .ok_or_else(|| io::Error::other("Choose a supported file template type."))?;
    save_template(root, template, contents, previous)
}

pub(in crate::workspace) fn create_scratch_buffer(root: &Path) -> io::Result<PathBuf> {
    create_scratch(root, Path::new("buffer.txt"), "")
}

fn template_path(root: &Path, template: &Template) -> io::Result<PathBuf> {
    let root = root.join(".sill");
    match fs::symlink_metadata(&root) {
        Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
            return Err(io::Error::other(
                "The project's .sill path must be a regular directory.",
            ));
        }
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    Ok(root.join(format!("template.{}.txt", template.extension)))
}

const MAX_TEMPLATE_BYTES: u64 = 64 * 1024;

fn read_template(root: &Path, template: &Template) -> io::Result<Option<String>> {
    let path = template_path(root, template)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= MAX_TEMPLATE_BYTES => {
            read_source_text(&path).map(Some)
        }
        Ok(_) => Err(io::Error::other(
            "Choose a regular file for the project template.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn save_template(
    root: &Path,
    template: &Template,
    contents: &str,
    previous: Option<&str>,
) -> io::Result<()> {
    use std::io::Write;
    if contents.len() as u64 > MAX_TEMPLATE_BYTES {
        return Err(io::Error::other("The template exceeds the size limit."));
    }
    let path = template_path(root, template)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing settings directory"))?;
    fs::create_dir_all(parent)?;
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    pending.write_all(contents.as_bytes())?;
    if read_template(root, template)?.as_deref() != previous {
        return Err(io::Error::other(
            "The template changed. Open it again before saving.",
        ));
    }
    if previous.is_some() {
        pending.persist(path)?;
    } else {
        pending.persist_noclobber(path)?;
    }
    Ok(())
}

fn scratch_directory(root: &Path) -> io::Result<PathBuf> {
    let data = std::env::var_os("SILL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|directory| directory.join("Sill")))
        .ok_or_else(|| io::Error::other("Sill’s local data directory is unavailable."))?;
    let identity = root
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        });
    Ok(data.join("scratches").join(format!("{identity:016x}")))
}

fn create_scratch(root: &Path, relative: &Path, contents: &str) -> io::Result<PathBuf> {
    if relative.components().count() != 1
        || !matches!(relative.components().next(), Some(Component::Normal(_)))
    {
        return Err(io::Error::other("Enter a name for the scratch file."));
    }
    let folder = scratch_directory(root)?;
    fs::create_dir_all(&folder)?;
    let folder = folder.canonicalize()?;
    for index in 0..1000 {
        let candidate = if index == 0 {
            relative.to_owned()
        } else {
            let stem = relative.file_stem().unwrap_or_default().to_string_lossy();
            let suffix = relative
                .extension()
                .map_or_else(String::new, |ext| format!(".{}", ext.to_string_lossy()));
            PathBuf::from(format!("{stem}-{index}{suffix}"))
        };
        match create_text_file(&folder, &candidate, contents) {
            Ok(path) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other(
        "Too many scratches share this name. Choose another name.",
    ))
}

pub(in crate::workspace) fn open_system(path: &Path, reveal: bool) -> io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.args(reveal.then_some("-R"));
        command.arg(path);
        command
    } else if cfg!(windows) {
        let mut command = Command::new("explorer.exe");
        if reveal {
            command.arg(format!("/select,{}", path.display()));
        } else {
            command.arg(path);
        }
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(if reveal {
            path.parent().unwrap_or(path)
        } else {
            path
        });
        command
    };
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "The system could not open {}.",
            path.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;
    use std::time::{Duration, Instant};

    #[test]
    fn moving_a_folder_protects_unsaved_tabs_and_overlapping_projects() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let folder = root.join("folder");
        let nested = folder.join("nested");
        fs::create_dir_all(&nested)?;
        let file = nested.join("notes.txt");
        fs::write(&file, "saved")?;
        let ctx = egui::Context::default();
        let mut workspace = Workspace::new(Project::open(&root)?);
        let dialog = || -> io::Result<ManageEntry> {
            Ok(ManageEntry {
                path: folder.clone(),
                operation: EntryOperation::Move,
                destination: "moved".to_owned(),
                stamp: EntryStamp::read(&root, &folder)?,
                focus: false,
            })
        };
        let pending = dialog()?;
        workspace
            .editor
            .restore_revision(&root, &file, "draft".into())?;
        workspace.commit_management(&ctx, pending);
        assert!(
            workspace
                .error
                .take()
                .unwrap()
                .contains("Save affected tabs")
        );
        assert_eq!(workspace.editor.code_source(&file)?, "draft");
        assert_eq!(fs::read_to_string(&file)?, "saved");

        workspace.editor.save_active()?;
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("open-project-roots"),
                std::sync::Arc::new(vec![root.clone(), nested.clone()]),
            );
        });
        workspace.commit_management(&ctx, dialog()?);
        assert!(workspace.error.take().unwrap().contains("another project"));
        assert_eq!(fs::read_to_string(&file)?, "draft");
        assert_eq!(
            crate::app::other_project_for_entry(&ctx, &nested, &file),
            Some(root.clone())
        );
        assert_eq!(
            crate::app::other_project_for_entry(&ctx, &root, &root.join("other")),
            None
        );
        Ok(())
    }

    #[test]
    fn starter_templates_create_only_new_project_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        for (_, path, text) in STARTERS {
            let file = create_starter(&root, Path::new(path), text, path.ends_with("Cargo.toml"))?;
            assert!(create_starter(&root, Path::new(path), "overwrite", false).is_err());
            assert_eq!(fs::read_to_string(file)?, *text);
        }
        assert!(root.join("my_crate/src/lib.rs").exists());
        fs::create_dir(root.join("existing"))?;
        assert!(create_starter(&root, Path::new("existing/Cargo.toml"), "", true).is_err());
        assert!(!root.join("existing/Cargo.toml").exists());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            assert!(create_starter(&root, Path::new("invalid/Cargo.toml"), "\0", true).is_err());
            assert!(!root.join("invalid").exists());
        }
        assert!(create_starter(&root, Path::new("../escape"), "", false).is_err());
        Ok(())
    }

    #[test]
    fn package_creation_is_exclusive_and_module_templates_are_distinct() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let package = crate::project::create_package(&root, Path::new("models"), "# init")?;
        assert!(crate::project::create_package(&root, Path::new("models"), "new").is_err());
        assert_eq!(fs::read_to_string(package)?, "# init");
        assert!(crate::project::create_package(&root, Path::new("../bad"), "").is_err());
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.run_project_tool(Action::NewTemplate("module"), &egui::Context::default());
        let Some(Dialog::New(dialog)) = &workspace.project_tools.dialog else {
            panic!()
        };
        assert_eq!(TEMPLATES[dialog.kind].extension, "rs");
        assert!(!dialog.contents.contains("fn main"));
        Ok(())
    }

    #[test]
    fn new_stylesheet_creates_and_opens_a_css_file() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let mut workspace = Workspace::new(Project::open(directory.path())?);
        let path = workspace.project.root.join("styles.css");
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        workspace.run_project_tool(Action::NewStylesheet, &ctx);
        let mut frame = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.project_tools_ui(ctx);
                },
            );
            workspace.editor.active_format().map(|format| format.0)
        };
        frame(Vec::new());
        frame(vec![egui::Event::Text("styles".into())]);
        frame(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let start = Instant::now();
        while frame(Vec::new()).is_none() && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(workspace.editor.active_path(), Some(path.as_path()));
        assert_eq!(workspace.editor.active_format().unwrap().0, "CSS");
        assert_eq!(fs::read_to_string(path)?, "");
        Ok(())
    }
}
