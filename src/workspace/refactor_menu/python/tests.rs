use std::fs;

use super::*;

fn snapshot(root: &Path, path: &str, text: &str, selected: &str) -> Source {
    let start = text.find(selected).unwrap();
    Source {
        root: root.to_owned(),
        path: root.join(path),
        text: text.into(),
        selection: start..start + selected.len(),
    }
}

fn root(directory: &tempfile::TempDir) -> PathBuf {
    directory.path().canonicalize().unwrap()
}

fn run_action(
    action: Action,
    source: &Source,
    name: &str,
    details: &str,
) -> Result<PythonPlan, String> {
    let python = std::env::var_os("SILL_PYTHON_REFACTOR_TEST").map(PathBuf::from);
    plan(
        action,
        source,
        &Inputs {
            name: name.to_owned(),
            details: details.to_owned(),
        },
        &ProjectTools {
            open_python: &Default::default(),
            python: python.as_deref(),
        },
        &AtomicBool::new(false),
    )
}

#[test]
fn export_refuses_collisions_and_installs_binary_and_assets_together() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let source = snapshot(&root, "book.ipynb", "{}", "");
    let staged = tempfile::tempdir().unwrap();
    let staging = staged.path().canonicalize().unwrap();
    let asset_relative = "book_files/chart.bin";
    let paths = ["book.pdf".into(), asset_relative.into()];
    fs::create_dir(staging.join("book_files")).unwrap();
    fs::write(staging.join(&paths[0]), b"%PDF-1.0\n\0").unwrap();
    fs::write(staging.join(asset_relative), b"binary\0").unwrap();
    assert!(NotebookExport::prepare(&source, &staging, &["../book.pdf".into()], false).is_err());
    let export = Files::Export(NotebookExport::prepare(&source, &staging, &paths, false).unwrap());
    assert_eq!(export.artifacts().len(), 2);

    fs::write(root.join("book.pdf"), b"keep").unwrap();
    assert!(export.apply(&root).is_err());
    assert_eq!(fs::read(root.join("book.pdf")).unwrap(), b"keep");
    assert!(!root.join("book_files").exists());

    fs::remove_file(root.join("book.pdf")).unwrap();
    export.apply(&root).unwrap();
    assert_eq!(fs::read(root.join("book.pdf")).unwrap(), b"%PDF-1.0\n\0");
    assert_eq!(fs::read(root.join(asset_relative)).unwrap(), b"binary\0");
}

#[test]
fn module_and_package_moves_preserve_encoding_and_protect_new_files() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let text = "from .peer import answer\n";
    let source = snapshot(&root, "feature.py", text, "");
    fs::write(&source.path, b"\xef\xbb\xbffrom .peer import answer\r\n").unwrap();
    let move_to_package =
        Files::Move(Move::prepare(&source, true, "from ..peer import answer\n").unwrap());
    assert_eq!(
        move_to_package.move_text(),
        Some("from ..peer import answer\n")
    );

    fs::write(&source.path, b"changed").unwrap();
    assert!(move_to_package.apply(&root).is_err());
    assert!(!root.join("feature").exists());
    fs::write(&source.path, b"\xef\xbb\xbffrom .peer import answer\r\n").unwrap();

    move_to_package.apply(&root).unwrap();
    assert!(!source.path.exists());
    let package = snapshot(
        &root,
        "feature/__init__.py",
        "from ..peer import answer\n",
        "",
    );
    assert_eq!(
        fs::read(&package.path).unwrap(),
        b"\xef\xbb\xbffrom ..peer import answer\r\n"
    );

    fs::write(root.join("feature/other.py"), b"value = 7").unwrap();
    assert!(Move::prepare(&package, false, text).is_err());
    fs::remove_file(root.join("feature/other.py")).unwrap();
    let move_to_module = Files::Move(Move::prepare(&package, false, text).unwrap());
    move_to_module.apply(&root).unwrap();
    assert!(!root.join("feature").exists());
    assert_eq!(
        fs::read(&source.path).unwrap(),
        b"\xef\xbb\xbffrom .peer import answer\r\n"
    );
}

#[test]
#[ignore = "requires a Python interpreter"]
fn extracts_inputs_and_outputs_and_introduces_attributes_after_the_docstring() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let text =
        "def calculate(price):\n    tax = price * 2\n    total = price + tax\n    return total\n";
    let source = snapshot(
        &root,
        "shop.py",
        text,
        "tax = price * 2\n    total = price + tax",
    );
    let extracted = run_action(Action::ExtractFunction, &source, "add_tax", "").unwrap();
    assert!(extracted.plan.text.contains("def add_tax(price):"));
    assert!(extracted.plan.text.contains("return tax, total"));
    assert!(extracted.plan.text.contains("tax, total = add_tax(price)"));

    let text = "class Pricing:\n    def apply(self):\n        return 17\n    def __init__(this):\n        \"\"\"Initialize.\"\"\"  # end";
    let source = snapshot(&root, "shop.py", text, "17");
    let revised = run_action(Action::IntroduceAttribute, &source, "rate", "").unwrap();
    assert!(revised.plan.text.contains("return self.rate"));
    assert!(
        revised
            .plan
            .text
            .ends_with("# end\n        this.rate = 17\n")
    );

    let source = snapshot(
        &root,
        "shop.py",
        "def flaky(toggle):\n    if toggle:\n        value = 5\n    print(value)\n",
        "print(value)",
    );
    assert!(run_action(Action::ExtractFunction, &source, "display", "").is_err());
}

#[test]
#[ignore = "requires a Python interpreter"]
fn converts_percent_cells_preserves_notebook_source_and_prepares_test_skeleton() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let script = snapshot(
        &root,
        "example.py",
        "# %% [markdown]\n# Demo\n# %%\ndef calculate():\n    return 'value'\n",
        "",
    );
    let converted = run_action(Action::ToNotebook, &script, "", "").unwrap();
    assert_eq!(converted.plan.text, script.text);
    let file = &converted.plan.creates[0];
    assert_eq!(file.0, root.join("example.ipynb"));
    let notebook: serde_json::Value = serde_json::from_str(&file.1).unwrap();
    assert_eq!(notebook["cells"][0]["cell_type"], "markdown");
    assert_eq!(notebook["cells"][1]["cell_type"], "code");

    let source = snapshot(&root, "example.ipynb", &file.1, "");
    let converted = run_action(Action::ToPythonFile, &source, "generated", "").unwrap();
    assert_eq!(converted.plan.text, file.1);
    assert!(converted.plan.creates[0].1.contains("# Demo"));
    assert!(converted.plan.creates[0].1.contains("def calculate():"));

    let tests = run_action(Action::GenerateTest, &script, "", "unittest").unwrap();
    let (path, text) = &tests.plan.creates[0];
    assert_eq!(path, &root.join("test_example.py"));
    assert!(text.contains("from example import calculate"));
    assert!(text.contains("def test_calculate(self)"));
}

#[test]
#[ignore = "requires Ruff and a Python interpreter"]
fn applies_safe_ruff_fixes_to_the_unsaved_editor_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let source = snapshot(&root, "example.py", "import unused\nprint('keep')\n", "");
    fs::write(&source.path, "print('saved')\n").unwrap();
    let result = run_action(Action::RuffFixes, &source, "", "").unwrap();
    assert_eq!(result.plan.text, "print('keep')\n");
    assert_eq!(
        fs::read_to_string(&source.path).unwrap(),
        "print('saved')\n"
    );
}

#[test]
#[ignore = "requires nbconvert in SILL_PYTHON_REFACTOR_TEST or the default Python interpreter"]
fn exports_array_form_cells_and_reviewable_attachments_without_executing_code() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let fixture = json!({
        "nbformat": 4,
        "nbformat_minor": 5,
        "metadata": {
            "language_info": {
                "name": "python",
                "file_extension": ".py",
                "nbconvert_exporter": "unavailable.module",
            }
        },
        "cells": [
            {
                "id": "documentation",
                "cell_type": "markdown",
                "metadata": {},
                "attachments": {"figure.png": {"image/png": "aGVsbG8="}},
                "source": ["![image](attachment:figure.png)\n"],
            },
            {
                "id": "example",
                "cell_type": "code",
                "metadata": {},
                "execution_count": null,
                "outputs": [],
                "source": ["raise AssertionError('Do not execute the notebook')\n"],
            },
        ],
    })
    .to_string();
    let source = snapshot(&root, "book.ipynb", &fixture, "");
    let markdown = run_action(
        Action::ExportNotebook(NotebookFormat::Markdown),
        &source,
        "",
        "",
    )
    .unwrap();
    assert_eq!(markdown.plan.text, source.text);
    let files = markdown.special.unwrap();
    let outputs = files.artifacts();
    assert_eq!(outputs[0].0, root.join("book.md"));
    assert!(
        str::from_utf8(&outputs[0].1)
            .unwrap()
            .contains("Do not execute the notebook")
    );
    assert_eq!(
        outputs[1],
        (root.join("book_attachments/figure.png"), b"hello".to_vec())
    );

    let script = run_action(
        Action::ExportNotebook(NotebookFormat::Script),
        &source,
        "",
        "",
    )
    .unwrap();
    let files = script.special.unwrap();
    assert_eq!(files.artifacts()[0].0, root.join("book.py"));
    assert!(files.artifacts()[0].1.starts_with(b"#!"));
}

#[test]
#[ignore = "requires Rope in the selected Python interpreter"]
fn real_rope_previews_moving_a_function_and_preserves_open_edits() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let root = root(&directory);
    let initial = "def answer():\n    return 40\n";
    let edited = initial.replace("40", "42");
    let caller = "from old import answer\nprint(answer())\n";
    fs::write(root.join("old.py"), initial).map_err(|error| error.to_string())?;
    fs::write(root.join("new.py"), "").map_err(|error| error.to_string())?;
    fs::write(root.join("caller.py"), caller).map_err(|error| error.to_string())?;
    let open_python = std::collections::BTreeMap::from([(
        root.join("caller.py"),
        format!("{caller}# unsaved\n"),
    )]);
    let python = std::env::var_os("SILL_PYTHON_REFACTOR_TEST").map(PathBuf::from);
    let changes = move_symbol::plan(
        &snapshot(&root, "old.py", &edited, "answer"),
        &Inputs {
            name: "new.py".into(),
            details: String::new(),
        },
        &ProjectTools {
            open_python: &open_python,
            python: python.as_deref(),
        },
        &AtomicBool::new(false),
    )?;
    assert!(
        changes
            .iter()
            .any(|change| change.path.ends_with("new.py") && change.after.contains("return 42"))
    );
    assert!(
        changes
            .iter()
            .any(|change| change.path.ends_with("caller.py")
                && change.after.contains("import new")
                && change.after.contains("new.answer()")
                && change.after.contains("# unsaved"))
    );
    assert_eq!(fs::read_to_string(root.join("old.py")).unwrap(), initial);
    assert_eq!(fs::read_to_string(root.join("caller.py")).unwrap(), caller);
    Ok(())
}
