use super::{Inputs, ProjectTools, Source, python_command, run};
use crate::{
    file_browser::{SearchUpdate, scan_project_entries},
    workspace::refactor_menu::SourceUpdate,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const SCRIPT: &str = include_str!("move_symbol.py");
pub(in crate::workspace::refactor_menu) const SNAPSHOT_LIMIT: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 2048;

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply {
    Edits { changes: BTreeMap<PathBuf, String> },
    Error { error: String },
}

pub(in crate::workspace::refactor_menu) fn plan(
    source: &Source,
    inputs: &Inputs,
    context: &ProjectTools<'_>,
    cancelled: &AtomicBool,
) -> Result<Vec<SourceUpdate>, String> {
    let relative = Path::new(inputs.name.trim());
    if !python_source(relative)
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("Enter the project-relative path to an existing .py module.".into());
    }
    let destination = source
        .root
        .join(relative)
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if destination == source.path
        || destination != source.root.join(relative)
        || !destination.is_file()
    {
        return Err("Choose a different .py module inside this project.".into());
    }
    let staged = tempfile::tempdir().map_err(|error| error.to_string())?;
    let originals = snapshot(source, context, staged.path(), cancelled)?;
    if !originals.contains_key(relative) {
        return Err("Choose a destination inside the scanned Python sources.".into());
    }
    let request = json!({
        "root": staged.path(),
        "source": source.path.strip_prefix(&source.root).map_err(|error| error.to_string())?,
        "target": relative,
        "line": source.text[..source.selection.start].bytes().filter(|byte| *byte == b'\n').count() + 1,
    });
    let mut command = Command::new(python_command(context, &source.root));
    command.args(["-I", "-c", SCRIPT]);
    let response = run(
        command,
        staged.path(),
        request.to_string().as_bytes(),
        Duration::from_secs(30),
        cancelled,
    )
    .map_err(|error| format!("Couldn’t run Rope in the project interpreter. {error}"))?;
    let reply: Reply = serde_json::from_slice(&response)
        .map_err(|error| format!("Rope returned an invalid preview. {error}"))?;
    let changes = match reply {
        Reply::Edits { changes } => changes,
        Reply::Error { error } => return Err(error),
    };
    let mut originals = originals;
    changes
        .into_iter()
        .map(|(path, mut after)| {
            let before = originals
                .remove(&path)
                .ok_or("Rope returned a file outside the snapshot.")?;
            if !before.is_empty()
                && before.contains("\r\n")
                && before.matches('\n').count() == before.matches("\r\n").count()
            {
                after = after.replace("\r\n", "\n").replace('\n', "\r\n");
            }
            Ok(SourceUpdate {
                path: source.root.join(path),
                before,
                after,
            })
        })
        .collect()
}

fn snapshot(
    source: &Source,
    context: &ProjectTools<'_>,
    staged: &Path,
    cancelled: &AtomicBool,
) -> Result<BTreeMap<PathBuf, String>, String> {
    let mut originals = BTreeMap::new();
    let mut remaining = SNAPSHOT_LIMIT;
    let mut result = Ok(());
    scan_project_entries(&source.root, false, true, false, None, |update| {
        if cancelled.load(Ordering::Relaxed) {
            result = Err(io::Error::other("The refactoring was cancelled."));
            return false;
        }
        let items = match update {
            SearchUpdate::Items(items) => items,
            SearchUpdate::Done { limited, skipped } => {
                if limited || skipped != 0 {
                    result = Err(io::Error::other(
                        "The project scan was incomplete. Open the Python package as a smaller project.",
                    ));
                }
                return false;
            }
        };
        for item in items {
            let path = &item.entry.path;
            if !python_source(path) {
                continue;
            }
            if originals.len() >= MAX_FILES {
                result = Err(io::Error::other(
                    "The project has more than 2048 Python modules. Open the package as a smaller project.",
                ));
                return false;
            }
            let copied = (|| {
                let relative = path.strip_prefix(&source.root).map_err(io::Error::other)?;
                let text = if *path == source.path {
                    source.text.clone()
                } else if let Some(text) = context.open_python.get(path) {
                    text.clone()
                } else {
                    if path.canonicalize()? != *path || !fs::symlink_metadata(path)?.is_file() {
                        return Err(io::Error::other(
                            "A Python file changed during the project scan.",
                        ));
                    }
                    let mut text = String::new();
                    File::open(path)?
                        .take(remaining as u64 + 1)
                        .read_to_string(&mut text)?;
                    text
                };
                remaining = remaining.checked_sub(text.len()).ok_or_else(|| {
                    io::Error::other(
                        "The Python sources exceed 32 MiB. Open the package as a smaller project.",
                    )
                })?;
                let output = staged.join(relative);
                fs::create_dir_all(output.parent().expect("staged file has a parent"))?;
                fs::write(&output, &text)?;
                originals.insert(relative.to_owned(), text);
                Ok(())
            })();
            if copied.is_err() {
                result = copied;
                return false;
            }
        }
        true
    });
    result.map_err(|error| format!("Couldn’t prepare the Python move. {error}"))?;
    if !source
        .path
        .strip_prefix(&source.root)
        .ok()
        .is_some_and(|path| originals.contains_key(path))
    {
        return Err("The active module is outside the scanned Python sources.".into());
    }
    Ok(originals)
}

fn python_source(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "py")
}
