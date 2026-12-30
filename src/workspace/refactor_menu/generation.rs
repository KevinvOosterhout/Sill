use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use serde::Deserialize;

use super::{Inputs, Plan, Source, react};

mod rust;

const SCRIPT: &str = include_str!("generation/generate.cjs");

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    Constructor,
    Getter,
    Setter,
    GetterAndSetter,
    ImplementMembers,
    DelegateMethods,
}

pub(super) fn available_path(action: Action, path: &Path, _selected: bool) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let javascript = matches!(extension, "js" | "jsx" | "mjs" | "cjs");
    let typescript = matches!(extension, "ts" | "tsx" | "mts" | "cts");
    match action {
        Action::Constructor | Action::Getter | Action::Setter | Action::DelegateMethods => {
            extension == "rs" || javascript || typescript
        }
        Action::GetterAndSetter => javascript || typescript,
        Action::ImplementMembers => {
            typescript
                && !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.ends_with(".d.ts")
                            || name.ends_with(".d.mts")
                            || name.ends_with(".d.cts")
                    })
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResultText {
    Text { text: String },
    Refused { error: String },
}

pub(super) fn plan(
    action: Action,
    source: &Source,
    _inputs: &Inputs,
    cancelled: &AtomicBool,
) -> Result<Plan, String> {
    if !available_path(action, &source.path, !source.selection.is_empty()) {
        return Err("Open a matching Rust, JavaScript, or TypeScript source file.".into());
    }
    if cancelled.load(Ordering::Relaxed) {
        return Err("The generation was canceled.".into());
    }
    source
        .text
        .get(source.selection.clone())
        .ok_or("The editor selection falls outside the active source text.")?;
    let text = if source.path.extension().is_some_and(|ext| ext == "rs") {
        rust::generate(action, &source.text, &source.selection)?
    } else {
        script(action, source, cancelled)?
    };
    Ok(Plan {
        text,
        creates: Vec::new(),
    })
}

fn script(action: Action, source: &Source, cancelled: &AtomicBool) -> Result<String, String> {
    let offset = |index| source.text[..index].encode_utf16().count();
    let request = serde_json::json!({
        "action": match action {
            Action::Constructor => "constructor",
            Action::Getter => "getter",
            Action::Setter => "setter",
            Action::GetterAndSetter => "accessors",
            Action::ImplementMembers => "implement",
            Action::DelegateMethods => "delegate",
        },
        "file": source.path.to_str().ok_or("The source path needs to be valid UTF-8.")?,
        "root": source.root.to_str().ok_or("The project path needs to be valid UTF-8.")?,
        "source": source.text,
        "start": offset(source.selection.start),
        "end": offset(source.selection.end),
    });
    let bytes = react::run_transform(&source.root, &request, cancelled, SCRIPT)
        .map_err(|error| format!("Couldn’t generate members with Node.js. {error}"))?;
    match serde_json::from_slice::<ResultText>(&bytes) {
        Ok(ResultText::Text { text }) => Ok(text),
        Ok(ResultText::Refused { error }) => Err(error),
        Err(_) => Err("The TypeScript code generator returned an invalid response.".into()),
    }
}

#[cfg(test)]
mod tests;
