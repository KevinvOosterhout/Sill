use super::Workspace;
use crate::{
    editing::changed_range,
    editor::Document,
    lsp::{Position, Span, file_uri},
    theme::{self, dialog},
};
use eframe::egui;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

mod angular;
mod generation;
mod python;
mod react;
mod rust;
mod snippets;
mod sql;
mod xml;

const SOURCE_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Angular,
    Generate(generation::Action),
    Python(python::Action),
    Snippet(snippets::Action),
    Xml(xml::Action),
    React(react::Action),
    Rust(rust::Action),
    Sql(sql::Action),
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[
        (
            "Convert to Function Component",
            Self::React(react::Action::ToFunction),
        ),
        (
            "Convert to Class Component",
            Self::React(react::Action::ToClass),
        ),
        ("Modify Object…", Self::Sql(sql::Action::ModifyObject)),
        ("Extract Routine…", Self::Sql(sql::Action::ExtractRoutine)),
        ("Table alias…", Self::Sql(sql::Action::Alias)),
        ("Introduce Field…", Self::Rust(rust::Action::IntroduceField)),
        (
            "Extract Struct Fields…",
            Self::Rust(rust::Action::ExtractFields),
        ),
        (
            "Extract Delegate…",
            Self::Rust(rust::Action::ExtractDelegate),
        ),
        ("Subquery as CTE", Self::Sql(sql::Action::ExtractCte)),
        ("Extract Angular Component…", Self::Angular),
        (
            "Extract React Component…",
            Self::React(react::Action::Extract),
        ),
        (
            "Constructor",
            Self::Generate(generation::Action::Constructor),
        ),
        ("Getter", Self::Generate(generation::Action::Getter)),
        ("Setter", Self::Generate(generation::Action::Setter)),
        (
            "Getter and Setter",
            Self::Generate(generation::Action::GetterAndSetter),
        ),
        (
            "Implement Members…",
            Self::Generate(generation::Action::ImplementMembers),
        ),
        (
            "Delegate Methods…",
            Self::Generate(generation::Action::DelegateMethods),
        ),
        (
            "Introduce Attribute…",
            Self::Python(python::Action::IntroduceAttribute),
        ),
        (
            "Extract Function…",
            Self::Python(python::Action::ExtractFunction),
        ),
        (
            "Convert to Python File",
            Self::Python(python::Action::ToPythonFile),
        ),
        (
            "Convert to Jupyter Notebook",
            Self::Python(python::Action::ToNotebook),
        ),
        (
            "Convert to Python Package",
            Self::Python(python::Action::ToPackage),
        ),
        (
            "Convert to Python Module",
            Self::Python(python::Action::ToModule),
        ),
        (
            "Generate Python Test…",
            Self::Python(python::Action::GenerateTest),
        ),
        ("Apply Ruff Fixes…", Self::Python(python::Action::RuffFixes)),
        (
            "Fix Open Python Files…",
            Self::Python(python::Action::RuffOpen),
        ),
        (
            "Move Python Class or Function…",
            Self::Python(python::Action::MoveSymbol),
        ),
        (
            "Export Notebook as Markdown",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::Markdown,
            )),
        ),
        (
            "Export Notebook as PDF",
            Self::Python(python::Action::ExportNotebook(python::NotebookFormat::Pdf)),
        ),
        (
            "Export Notebook as HTML",
            Self::Python(python::Action::ExportNotebook(python::NotebookFormat::Html)),
        ),
        (
            "Export Notebook as ASCII Doc",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::AsciiDoc,
            )),
        ),
        (
            "Export Notebook as Custom Template…",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::CustomTemplate,
            )),
        ),
        (
            "Export Notebook as LaTeX",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::Latex,
            )),
        ),
        (
            "Export Notebook as Qt PDF",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::QtPdf,
            )),
        ),
        (
            "Export Notebook as Qt PNG",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::QtPng,
            )),
        ),
        (
            "Export Notebook as ReStructured Text",
            Self::Python(python::Action::ExportNotebook(python::NotebookFormat::Rst)),
        ),
        (
            "Export Notebook as Executable Script",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::Script,
            )),
        ),
        (
            "Export Notebook as Reveal.js Slides",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::Slides,
            )),
        ),
        (
            "Export Notebook as Web PDF",
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::WebPdf,
            )),
        ),
        ("XML Tag…", Self::Xml(xml::Action::GenerateTag)),
        (
            "Add a New Column to the Table Before the Current One",
            Self::Xml(xml::Action::ColumnBefore),
        ),
        (
            "Add a New Column to the Table After the Current One",
            Self::Xml(xml::Action::ColumnAfter),
        ),
        ("XML Rename Tag…", Self::Xml(xml::Action::RenameTag)),
        (
            "XML Rename Attribute…",
            Self::Xml(xml::Action::RenameAttribute),
        ),
        ("XML Delete Tag…", Self::Xml(xml::Action::DeleteTag)),
        (
            "XML Delete Attribute…",
            Self::Xml(xml::Action::DeleteAttribute),
        ),
        ("XML Add Attribute…", Self::Xml(xml::Action::AddAttribute)),
        ("XML Add Subtag…", Self::Xml(xml::Action::AddSubtag)),
        (
            "XML Change Attribute Value…",
            Self::Xml(xml::Action::ChangeAttributeValue),
        ),
        ("XML Unwrap Tag…", Self::Xml(xml::Action::UnwrapTag)),
        ("XML Wrap Tag…", Self::Xml(xml::Action::WrapTag)),
        (
            "XML Wrap Tag Contents…",
            Self::Xml(xml::Action::WrapTagContents),
        ),
        (
            "XML Convert Tag Contents to Attribute…",
            Self::Xml(xml::Action::ConvertTagContentsToAttribute),
        ),
        (
            "XML Replace Tag with Attribute…",
            Self::Xml(xml::Action::ReplaceTagWithAttribute),
        ),
        (
            "XML Replace Attribute with Tag…",
            Self::Xml(xml::Action::ReplaceAttributeWithTag),
        ),
        (
            "XML Move Attribute In…",
            Self::Xml(xml::Action::MoveAttributeIn),
        ),
        (
            "XML Move Attribute Out…",
            Self::Xml(xml::Action::MoveAttributeOut),
        ),
    ];

    pub(super) fn commands() -> impl Iterator<Item = (&'static str, Self)> {
        Self::ITEMS.iter().copied().chain(
            snippets::Action::ITEMS
                .iter()
                .map(|&(name, action)| (name, Self::Snippet(action))),
        )
    }

    fn info(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Snippet(action) => action.info(),
            Self::Generate(generation::Action::Constructor) => (
                "Constructor",
                "",
                "",
                "Place the caret in a Rust named struct or a JavaScript or TypeScript class.",
            ),
            Self::Generate(generation::Action::Getter) => (
                "Getter",
                "",
                "",
                "Place the caret on a declared field, or select several complete fields.",
            ),
            Self::Generate(generation::Action::Setter) => (
                "Setter",
                "",
                "",
                "Place the caret on a declared field, or select several complete fields.",
            ),
            Self::Generate(generation::Action::GetterAndSetter) => (
                "Getter and Setter",
                "",
                "",
                "Place the caret on a JavaScript or TypeScript field, or select several complete fields.",
            ),
            Self::Generate(generation::Action::ImplementMembers) => (
                "Implement Members…",
                "",
                "",
                "Place the caret in a TypeScript class with a local interface or abstract class to implement.",
            ),
            Self::Generate(generation::Action::DelegateMethods) => (
                "Delegate Methods…",
                "",
                "",
                "Place the caret on a field whose local type provides methods.",
            ),
            Self::Python(python::Action::IntroduceAttribute) => (
                "Introduce Attribute…",
                "Attribute name",
                "",
                "Select a value inside a Python instance method.",
            ),
            Self::Python(python::Action::ExtractFunction) => (
                "Extract Function…",
                "Function name",
                "",
                "Select complete Python statements or a supported expression.",
            ),
            Self::Python(python::Action::ToPythonFile) => (
                "Convert to Python File",
                "Output base name (optional)",
                "",
                "Convert the current Python notebook to a sibling script.",
            ),
            Self::Python(python::Action::ToNotebook) => (
                "Convert to Jupyter Notebook",
                "Output base name (optional)",
                "",
                "Convert the current Python file to a sibling notebook.",
            ),
            Self::Python(python::Action::ToPackage) => (
                "Convert to Python Package",
                "",
                "",
                "Move a Python module into a new package as __init__.py. Save the active file before moving it.",
            ),
            Self::Python(python::Action::ToModule) => (
                "Convert to Python Module",
                "",
                "",
                "Move a standalone package initializer to a sibling Python module. Save the active file before moving it.",
            ),
            Self::Python(python::Action::GenerateTest) => (
                "Generate Python Test…",
                "Output base name (optional)",
                "Test framework",
                "Choose pytest or unittest to generate a test skeleton for the current Python file.",
            ),
            Self::Python(python::Action::MoveSymbol) => (
                "Move Python Class or Function",
                "Destination module",
                "",
                "Place the caret on the declaration of a top-level class or function. Enter an existing .py file relative to the project root.",
            ),
            Self::Python(python::Action::RuffOpen) => (
                "Fix Open Python Files…",
                "",
                "",
                "Review safe Ruff fixes for all open Python files in this project, including unsaved edits.",
            ),
            Self::Python(python::Action::RuffFixes) => (
                "Apply Ruff Fixes…",
                "",
                "",
                "Run Ruff safe fixes against the current Python buffer.",
            ),
            Self::Python(python::Action::ExportNotebook(
                python::NotebookFormat::CustomTemplate,
            )) => (
                "Export Notebook as Custom Template",
                "Output base name (optional)",
                "Installed template",
                "Render the notebook using an installed nbconvert HTML template.",
            ),
            Self::Python(python::Action::ExportNotebook(format)) => (
                notebook_export_title(format),
                "Output base name (optional)",
                "",
                "Render the active notebook with the project’s nbconvert environment.",
            ),
            Self::Xml(xml::Action::GenerateTag) => (
                "XML Tag…",
                "Tag name",
                "",
                "Place the caret where the tag belongs, or select XML content to wrap.",
            ),
            Self::Xml(xml::Action::ColumnBefore) => (
                "Add a New Column to the Table Before the Current One",
                "",
                "",
                "Place the caret in a cell of a regular HTML table.",
            ),
            Self::Xml(xml::Action::ColumnAfter) => (
                "Add a New Column to the Table After the Current One",
                "",
                "",
                "Place the caret in a cell of a regular HTML table.",
            ),
            Self::Xml(xml::Action::RenameTag) => (
                "Rename Tag…",
                "New tag name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::RenameAttribute) => (
                "Rename Attribute…",
                "New attribute name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::DeleteTag) => (
                "Delete Tag…",
                "",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::DeleteAttribute) => (
                "Delete Attribute…",
                "",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::AddAttribute) => (
                "Add Attribute…",
                "Attribute name",
                "Value (optional)",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::AddSubtag) => (
                "Add Subtag…",
                "Subtag name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::ChangeAttributeValue) => (
                "Change Attribute Value…",
                "New value (may be empty)",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::UnwrapTag) => (
                "Unwrap Tag…",
                "",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::WrapTag) => (
                "Wrap Tag…",
                "Wrapper tag name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::WrapTagContents) => (
                "Wrap Tag Contents…",
                "Wrapper tag name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::ConvertTagContentsToAttribute) => (
                "Convert Tag Contents to Attribute…",
                "Attribute name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::ReplaceTagWithAttribute) => (
                "Replace Tag with Attribute…",
                "Attribute name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::ReplaceAttributeWithTag) => (
                "Replace Attribute with Tag…",
                "Subtag name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::MoveAttributeIn) => (
                "Move Attribute In…",
                "Direct child tag name",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Xml(xml::Action::MoveAttributeOut) => (
                "Move Attribute Out…",
                "",
                "",
                "Place the caret on the XML element or attribute you want to change.",
            ),
            Self::Angular => (
                "Extract Angular Component",
                "Component name",
                "",
                "Select complete HTML elements in a standalone Angular component template. Use a kebab-case name such as item-card.",
            ),
            Self::React(react::Action::ToFunction) => (
                "Convert to Function Component",
                "",
                "",
                "Place the caret in a React class component to convert it.",
            ),
            Self::React(react::Action::ToClass) => (
                "Convert to Class Component",
                "",
                "",
                "Place the caret in a React function component to convert it.",
            ),
            Self::React(react::Action::Extract) => (
                "Extract React Component",
                "Component name",
                "",
                "Select a complete JSX element or fragment. Use a PascalCase component name.",
            ),
            Self::Rust(rust::Action::IntroduceField) => (
                "Introduce Field",
                "Field name",
                "Field type",
                "Select a scalar literal inside a method on a private Rust struct.",
            ),
            Self::Rust(rust::Action::ExtractFields) => (
                "Extract Struct Fields",
                "New struct name",
                "Field name on the original struct",
                "Select complete fields in a private Rust struct.",
            ),
            Self::Rust(rust::Action::ExtractDelegate) => (
                "Extract Delegate",
                "Delegate type name",
                "Field name on the original struct",
                "Select complete methods to move to a delegate.",
            ),
            Self::Sql(sql::Action::ModifyObject) => (
                "Modify Object",
                "Operation",
                "Change",
                "Place the caret in a CREATE TABLE statement. Enter add column, rename column, or rename table. Example changes include nickname TEXT, old_name TO new_name, or new_table_name.",
            ),
            Self::Sql(sql::Action::ExtractRoutine) => (
                "Extract Routine",
                "Function name",
                "Return columns and types",
                "Select a PostgreSQL SELECT statement or place the caret in it. Enter named return columns such as id bigint, title text.",
            ),
            Self::Sql(sql::Action::Alias) => (
                "Table alias",
                "Alias name",
                "",
                "Place the caret on a table in FROM or JOIN.",
            ),
            Self::Sql(sql::Action::ExtractCte) => (
                "Subquery as CTE",
                "CTE name",
                "",
                "Select a parenthesized SELECT in FROM or JOIN.",
            ),
        }
    }

    fn optional_name(self) -> bool {
        match self {
            Self::Snippet(action) => action.optional_name(),
            Self::Python(
                python::Action::ToPythonFile
                | python::Action::ToNotebook
                | python::Action::GenerateTest
                | python::Action::ExportNotebook(_),
            )
            | Self::Xml(xml::Action::ChangeAttributeValue) => true,
            _ => false,
        }
    }

    fn optional_details(self) -> bool {
        matches!(self, Self::Xml(xml::Action::AddAttribute))
    }

    fn defaults(self) -> Inputs {
        match self {
            Self::Snippet(action) => action.defaults(),
            Self::Sql(sql::Action::ModifyObject) => Inputs {
                name: "add column".into(),
                ..Inputs::default()
            },
            Self::Python(python::Action::GenerateTest) => Inputs {
                details: "pytest".into(),
                ..Inputs::default()
            },
            _ => Inputs::default(),
        }
    }

    fn move_file(self) -> bool {
        matches!(
            self,
            Self::Python(python::Action::ToPackage | python::Action::ToModule)
        )
    }

    fn uses_notebook(self) -> bool {
        matches!(
            self,
            Self::Python(python::Action::ToPythonFile | python::Action::ExportNotebook(_))
        )
    }

    fn inputs(self, form: &Inputs) -> Inputs {
        let mut inputs = Inputs {
            name: form.name.trim().into(),
            details: form.details.trim().into(),
        };
        match self {
            Self::Xml(xml::Action::ChangeAttributeValue) => inputs.name.clone_from(&form.name),
            Self::Xml(xml::Action::AddAttribute) => inputs.details.clone_from(&form.details),
            _ => {}
        }
        inputs
    }

    fn accepts(self, path: &Path, selected: bool) -> bool {
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        match self {
            Self::Generate(action) => generation::available_path(action, path, selected),
            Self::Python(action) => python::available_path(action, path, selected),
            Self::Snippet(action) => snippets::available_path(action, path),
            Self::Xml(action) => xml::available_path(action, path, selected),
            Self::Angular => matches!(extension, "html" | "ts") && selected,
            Self::React(action) => {
                react::available_path(action, path)
                    && (!matches!(action, react::Action::Extract) || selected)
            }
            Self::Rust(_) => extension == "rs" && selected,
            Self::Sql(action) => {
                (extension.eq_ignore_ascii_case("sql") || extension.eq_ignore_ascii_case("ddl"))
                    && (!matches!(action, sql::Action::ExtractCte) || selected)
            }
        }
    }
}

fn notebook_export_title(format: python::NotebookFormat) -> &'static str {
    match format {
        python::NotebookFormat::Markdown => "Export Notebook as Markdown",
        python::NotebookFormat::Pdf => "Export Notebook as PDF",
        python::NotebookFormat::Html => "Export Notebook as HTML",
        python::NotebookFormat::AsciiDoc => "Export Notebook as ASCII Doc",
        python::NotebookFormat::CustomTemplate => "Export Notebook as Custom Template…",
        python::NotebookFormat::Latex => "Export Notebook as LaTeX",
        python::NotebookFormat::QtPdf => "Export Notebook as Qt PDF",
        python::NotebookFormat::QtPng => "Export Notebook as Qt PNG",
        python::NotebookFormat::Rst => "Export Notebook as ReStructured Text",
        python::NotebookFormat::Script => "Export Notebook as Executable Script",
        python::NotebookFormat::Slides => "Export Notebook as Reveal.js Slides",
        python::NotebookFormat::WebPdf => "Export Notebook as Web PDF",
    }
}

struct Source {
    root: PathBuf,
    path: PathBuf,
    text: String,
    selection: Range<usize>,
}

#[derive(Clone, Default)]
struct Inputs {
    name: String,
    details: String,
}

struct ProjectTools<'a> {
    python: Option<&'a Path>,
    open_python: &'a BTreeMap<PathBuf, String>,
}

struct Plan {
    text: String,
    creates: Vec<(PathBuf, String)>,
}

struct SourceUpdate {
    path: PathBuf,
    before: String,
    after: String,
}

enum Prepared {
    Edit {
        edit: Value,
        expected: BTreeMap<PathBuf, String>,
    },
    Files(FileReview),
}

struct FileReview {
    files: Arc<python::Files>,
    diff: Vec<(bool, String)>,
}

struct FileApply {
    moved: Option<std::io::Result<Document>>,
}

struct Form {
    action: Action,
    root: PathBuf,
    path: PathBuf,
    revision: u64,
    selection: Span,
    inputs: Inputs,
    error: Option<String>,
    pending: Option<Pending>,
    files: Option<FileReview>,
    apply: Option<Receiver<Result<FileApply, String>>>,
    focus: bool,
}

struct Pending {
    result: Receiver<Result<Prepared, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct State {
    form: Option<Form>,
}

impl Workspace {
    pub(super) fn refactor_menu_open(&self) -> bool {
        self.refactor_menu.form.is_some()
    }

    pub(super) fn refactor_menu_enabled(&self, action: Action) -> bool {
        self.editor.active_document().is_some_and(|doc| {
            doc.path.starts_with(&self.project.root)
                && doc.text.len() <= SOURCE_LIMIT
                && action.accepts(&doc.path, doc.selection.start != doc.selection.end)
        })
    }

    pub(super) fn refactor_menu_unavailable_reason(&self, action: Action) -> &'static str {
        match self.editor.active_document() {
            None => "Open a source file in this project.",
            Some(doc) if !doc.path.starts_with(&self.project.root) => {
                "Open a source file in this project."
            }
            Some(doc) if doc.text.len() > SOURCE_LIMIT => "Open a source file up to 2 MiB.",
            Some(doc) if action.accepts(&doc.path, true) => "Select the source to refactor.",
            _ => "Open a matching source file in this project.",
        }
    }

    pub(super) fn run_refactor_menu(&mut self, action: Action, ctx: &egui::Context) {
        if !self.refactor_menu_enabled(action) {
            return;
        }
        if action.uses_notebook()
            && let Err(error) = self.stage_notebook_for_refactoring()
        {
            self.error = Some(error);
            return;
        }
        let Some(doc) = self.editor.active_document() else {
            return;
        };
        self.refactor_menu.form = Some(Form {
            action,
            root: self.project.root.clone(),
            path: doc.path.clone(),
            revision: doc.revision,
            selection: doc.selection,
            inputs: action.defaults(),
            error: None,
            pending: None,
            files: None,
            apply: None,
            focus: true,
        });
        ctx.request_repaint();
    }

    pub(super) fn refactor_files_applying(&self) -> bool {
        self.refactor_menu
            .form
            .as_ref()
            .is_some_and(|form| form.apply.is_some())
    }

    pub(super) fn refactor_menu_ui(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.refactor_menu.form.take() else {
            return;
        };
        if form.files.is_some() {
            if self.refactor_files_ui(ctx, &mut form) {
                self.refactor_menu.form = Some(form);
            }
            return;
        }
        let Some(doc) = self.editor.active_document().filter(|doc| {
            form.root == self.project.root && doc.path == form.path && doc.revision == form.revision
        }) else {
            self.editor.focus();
            return;
        };
        if let Some(result) = form
            .pending
            .as_ref()
            .and_then(|pending| poll(&pending.result))
        {
            form.pending = None;
            match result {
                Ok(Prepared::Files(files)) => {
                    form.files = Some(files);
                    self.refactor_menu.form = Some(form);
                    ctx.request_repaint();
                    return;
                }
                Ok(Prepared::Edit { edit, expected }) => {
                    match self.intelligence.review_checked_local_edit(
                        &form.root,
                        &self.editor,
                        &edit,
                        expected,
                    ) {
                        Ok(()) => {
                            self.editor.focus();
                            self.sync_code_dock();
                            return;
                        }
                        Err(error) => form.error = Some(error),
                    }
                }
                Err(error) => form.error = Some(error),
            }
        }

        let (title, name, details, hint) = form.action.info();
        let pending = form.pending.is_some();
        let response = dialog::show(ctx, egui::Id::new("source-refactoring"), 540.0, |ui| {
            let close = dialog::header(ui, title);
            ui.label(hint);
            ui.add_enabled_ui(!pending, |ui| {
                if !name.is_empty() {
                    let label = ui.label(name);
                    let response = ui
                        .add(
                            theme::text_field(&mut form.inputs.name)
                                .char_limit(180)
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(label.id);
                    if form.focus {
                        response.request_focus();
                    }
                }
                if !details.is_empty() {
                    let label = ui.label(details);
                    ui.add(
                        theme::text_field(&mut form.inputs.details)
                            .char_limit(1000)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.id);
                }
            });
            form.focus = false;
            if pending {
                ui.label("Preparing changes…");
            }
            if let Some(error) = &form.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            let enabled = !pending
                && (name.is_empty()
                    || form.action.optional_name()
                    || !form.inputs.name.trim().is_empty())
                && (details.is_empty()
                    || form.action.optional_details()
                    || !form.inputs.details.trim().is_empty());
            let review = dialog::footer(ui, |ui| {
                theme::primary_action(ui, enabled, "Review Changes").clicked()
            });
            (close, review)
        });
        if response.inner.0 || response.should_close() {
            self.editor.focus();
            return;
        }
        if response.inner.1 {
            if form.action.move_file() && self.editor.resource_is_dirty(&form.path) {
                form.error = Some("Save the active Python file before moving it.".into());
                self.refactor_menu.form = Some(form);
                return;
            }
            let companion = if matches!(form.action, Action::Angular) {
                angular::companion_path(&form.path).and_then(|path| {
                    self.editor
                        .documents()
                        .iter()
                        .find(|doc| doc.path == path)
                        .map(|doc| doc.text.clone())
                })
            } else {
                None
            };
            let batch = matches!(form.action, Action::Python(python::Action::RuffOpen));
            let overlays = if batch
                || matches!(form.action, Action::Python(python::Action::MoveSymbol))
            {
                let mut overlays = BTreeMap::new();
                let mut bytes = 0;
                for document in self.editor.documents().iter().filter(|document| {
                    document.path != form.path
                        && document.path.starts_with(&form.root)
                        && document
                            .path
                            .extension()
                            .is_some_and(|ext| ext == "py" || batch && ext == "pyi")
                        && (batch || self.editor.resource_is_dirty(&document.path))
                }) {
                    bytes += document.text.len();
                    if batch && (overlays.len() >= 95 || bytes + doc.text.len() > 16 * 1024 * 1024)
                    {
                        form.error = Some(
                            "Close some Python files. Review supports up to 96 files and 16 MiB."
                                .into(),
                        );
                        self.refactor_menu.form = Some(form);
                        return;
                    }
                    if bytes > python::move_symbol::SNAPSHOT_LIMIT {
                        form.error = Some("The open Python buffers exceed 32 MiB.".into());
                        self.refactor_menu.form = Some(form);
                        return;
                    }
                    overlays.insert(document.path.clone(), document.text.clone());
                }
                overlays
            } else {
                BTreeMap::new()
            };
            let result = form
                .selection
                .bytes(&doc.text)
                .ok_or("Select source in the current editor.".to_owned())
                .and_then(|selection| {
                    spawn(
                        form.action,
                        Source {
                            root: form.root.clone(),
                            path: form.path.clone(),
                            text: doc.text.clone(),
                            selection,
                        },
                        form.action.inputs(&form.inputs),
                        companion,
                        overlays,
                        self.project.python.selected().map(Path::to_owned),
                        ctx,
                    )
                });
            match result {
                Ok(receiver) => {
                    form.error = None;
                    form.pending = Some(receiver);
                }
                Err(error) => form.error = Some(error),
            }
        }
        self.refactor_menu.form = Some(form);
    }

    fn refactor_files_ui(&mut self, ctx: &egui::Context, form: &mut Form) -> bool {
        let Some(review) = &form.files else {
            return false;
        };
        let files = &review.files;
        if let Some(result) = form.apply.as_ref().and_then(poll) {
            form.apply = None;
            match result {
                Ok(applied) => {
                    let message = if let Some((from, to)) = files.move_paths() {
                        let (updated, error) = match applied.moved {
                            Some(Ok(document)) => (Some(document), None),
                            Some(Err(error)) => (None, Some(error)),
                            None => (None, None),
                        };
                        self.editor.sync_reviewed_move(from, to, updated);
                        self.tree.reveal(&self.project.root, to);
                        self.editor.invalidate_diff();
                        let path = to.strip_prefix(&form.root).unwrap_or(to).display();
                        error.map_or_else(
                            || format!("Moved to {path}"),
                            |error| format!("Moved to {path}. Couldn’t reload the tab. {error}"),
                        )
                    } else {
                        format!("Exported {} files.", files.artifacts().len())
                    };
                    self.intelligence.tell(message);
                    self.tree.refresh();
                    self.git.refresh();
                    self.editor.focus();
                    return false;
                }
                Err(error) => form.error = Some(error),
            }
        }
        let applying = form.apply.is_some();
        let same_buffer = self.editor.active_document().is_some_and(|doc| {
            doc.path == form.path && doc.revision == form.revision && form.root == self.project.root
        });
        let clean_move = !form.action.move_file() || !self.editor.resource_is_dirty(&form.path);
        let response = dialog::show(
            ctx,
            egui::Id::new("source-refactoring-files"),
            600.0,
            |ui| {
                let close = ui
                    .add_enabled_ui(!applying, |ui| dialog::header(ui, "Review File Changes"))
                    .inner;
                if let Some((from, to)) = files.move_paths() {
                    ui.label(format!(
                        "Move {}",
                        from.strip_prefix(&form.root).unwrap_or(from).display()
                    ));
                    ui.label(format!(
                        "To {}",
                        to.strip_prefix(&form.root).unwrap_or(to).display()
                    ));
                    if !review.diff.is_empty() {
                        egui::ScrollArea::both().max_height(240.0).show(ui, |ui| {
                            for (added, line) in &review.diff {
                                let (sign, color) = if *added {
                                    ('+', crate::theme::colors(ui.ctx()).success)
                                } else {
                                    ('−', ui.visuals().error_fg_color)
                                };
                                ui.colored_label(
                                    color,
                                    egui::RichText::new(format!("{sign} {line}")).monospace(),
                                );
                            }
                        });
                    }
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            for (path, bytes) in files.artifacts() {
                                ui.horizontal(|ui| {
                                    ui.monospace(
                                        path.strip_prefix(&form.root)
                                            .unwrap_or(path)
                                            .display()
                                            .to_string(),
                                    );
                                    ui.label(format!("{} bytes", bytes.len()));
                                });
                            }
                        });
                }
                if !same_buffer || !clean_move {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "The source changed. Close this review and prepare it again.",
                    );
                }
                if let Some(error) = &form.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if applying {
                    ui.spinner();
                }
                let apply = dialog::footer(ui, |ui| {
                    theme::primary_action(
                        ui,
                        !applying && same_buffer && clean_move,
                        "Apply File Changes",
                    )
                    .clicked()
                });
                (close, apply)
            },
        );
        if !applying && (response.inner.0 || response.should_close()) {
            self.editor.focus();
            return false;
        }
        if response.inner.1 {
            let files = Arc::clone(files);
            let root = form.root.clone();
            let repaint = ctx.clone();
            let viewport = ctx.viewport_id();
            let (sender, receiver) = mpsc::sync_channel(1);
            let result = std::thread::Builder::new()
                .name("sill-refactoring-files".into())
                .spawn(move || {
                    let result = files.apply(&root).map(|()| FileApply {
                        moved: files
                            .move_paths()
                            .map(|(_, to)| Document::read(to.to_owned())),
                    });
                    let _ = sender.send(result);
                    repaint.request_repaint_of(viewport);
                });
            match result {
                Ok(_) => form.apply = Some(receiver),
                Err(error) => form.error = Some(format!("Couldn’t apply file changes. {error}")),
            }
        }
        true
    }
}

fn poll<T>(receiver: &Receiver<Result<T, String>>) -> Option<Result<T, String>> {
    match receiver.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            Some(Err("Couldn’t prepare this refactoring. Try again.".into()))
        }
    }
}

fn spawn(
    action: Action,
    source: Source,
    inputs: Inputs,
    companion: Option<String>,
    open_python: BTreeMap<PathBuf, String>,
    python: Option<PathBuf>,
    ctx: &egui::Context,
) -> Result<Pending, String> {
    let (sender, result) = mpsc::sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancelled = Arc::clone(&cancelled);
    let ctx = ctx.clone();
    let viewport = ctx.viewport_id();
    std::thread::Builder::new()
        .name("sill-source-refactoring".into())
        .spawn(move || {
            let result = prepare(
                action,
                source,
                &inputs,
                companion,
                &ProjectTools {
                    python: python.as_deref(),
                    open_python: &open_python,
                },
                &worker_cancelled,
            );
            if !worker_cancelled.load(Ordering::Relaxed) && sender.send(result).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(Pending { result, cancelled })
}

fn prepare(
    action: Action,
    source: Source,
    inputs: &Inputs,
    companion: Option<String>,
    project: &ProjectTools<'_>,
    cancelled: &AtomicBool,
) -> Result<Prepared, String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err("The refactoring was cancelled.".into());
    }
    let mut updates = Vec::new();
    let plan = match action {
        Action::Generate(action) => generation::plan(action, &source, inputs, cancelled)?,
        Action::Python(python::Action::MoveSymbol) => {
            updates = python::move_symbol::plan(&source, inputs, project, cancelled)?;
            Plan {
                text: source.text.clone(),
                creates: Vec::new(),
            }
        }
        Action::Python(action) => {
            if matches!(action, python::Action::RuffOpen) {
                for (path, text) in project.open_python {
                    if cancelled.load(Ordering::Relaxed) {
                        return Err("Cancelled batch fixes.".into());
                    }
                    let other = Source {
                        root: source.root.clone(),
                        path: path.clone(),
                        text: text.clone(),
                        selection: 0..0,
                    };
                    let result = python::plan(action, &other, inputs, project, cancelled)
                        .map_err(|error| format!("{} · {error}", path.display()))?;
                    updates.push(SourceUpdate {
                        path: path.clone(),
                        before: other.text,
                        after: result.plan.text,
                    });
                }
            }
            let result = python::plan(action, &source, inputs, project, cancelled)?;
            if let Some(files) = result.special {
                let diff = files.move_text().map_or_else(Vec::new, |text| {
                    crate::lsp::refactoring::review_lines(&source.text, text)
                });
                return Ok(Prepared::Files(FileReview {
                    files: Arc::new(files),
                    diff,
                }));
            }
            result.plan
        }
        Action::Snippet(action) => snippets::plan(action, &source, inputs)?,
        Action::Xml(action) => xml::plan(action, &source, inputs)?,
        Action::Angular => {
            let (plan, update) = angular::plan(&source, inputs, companion)?;
            updates.extend(update);
            plan
        }
        Action::React(action) if react::available(action, &source) => {
            react::plan(action, &source, inputs, cancelled)?
        }
        Action::Rust(action) if rust::available(action, &source) => {
            rust::plan(action, &source, inputs)?
        }
        Action::Sql(action) if sql::available(action, &source) => {
            sql::plan(action, &source, inputs)?
        }
        _ => return Err("This refactoring is unavailable at the current selection.".into()),
    };
    updates.push(SourceUpdate {
        path: source.path,
        before: source.text,
        after: plan.text,
    });
    let mut expected = BTreeMap::new();
    let mut changes = Vec::new();
    let mut paths = BTreeSet::new();
    for SourceUpdate {
        path,
        before,
        after,
    } in updates
    {
        if before == after {
            continue;
        }
        let uri = edit_uri(&source.root, &path, &mut paths)?;
        let (old, new) = changed_range(&before, &after);
        let range = Span {
            start: Position::at(&before, old.start),
            end: Position::at(&before, old.end),
        };
        let change = json!({"range": range, "newText": &after[new]});
        changes.push(json!({"textDocument": {"uri": uri}, "edits": [change]}));
        expected.insert(path, before);
    }
    for (path, text) in plan.creates {
        let uri = edit_uri(&source.root, &path, &mut paths)?;
        changes.push(json!({"kind": "create", "uri": uri}));
        changes.push(json!({"textDocument": {"uri": uri}, "edits": [
            {"range": Span::default(), "newText": text}
        ]}));
    }
    if changes.is_empty() {
        return Err("This refactoring would leave the source unchanged.".into());
    }
    Ok(Prepared::Edit {
        edit: json!({"documentChanges": changes}),
        expected,
    })
}

fn edit_uri(root: &Path, path: &Path, paths: &mut BTreeSet<PathBuf>) -> Result<String, String> {
    if !path.starts_with(root) || !paths.insert(path.to_owned()) {
        return Err("Choose a distinct file inside the current project.".into());
    }
    file_uri(path).ok_or_else(|| "The refactoring produced an invalid file path.".into())
}
