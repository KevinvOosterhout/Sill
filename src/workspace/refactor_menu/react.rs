use std::io::{self, Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{Inputs, Plan, Source};

const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const TRANSFORM: &str = include_str!("react/transform.cjs");

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    ToFunction,
    ToClass,
    Extract,
}

pub(super) fn available(action: Action, request: &Source) -> bool {
    available_path(action, &request.path)
}

pub(super) fn available_path(action: Action, path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    match action {
        Action::Extract => matches!(extension, "js" | "jsx" | "tsx" | "mjs" | "cjs"),
        Action::ToClass | Action::ToFunction => matches!(
            extension,
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
        ),
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Response {
    Success { text: String },
    Refused { error: String },
}

pub(super) fn plan(
    action: Action,
    source: &Source,
    inputs: &Inputs,
    cancel: &AtomicBool,
) -> Result<Plan, String> {
    if !available(action, source) {
        return Err("Open a JavaScript or TypeScript file to refactor a React component.".into());
    }
    if source.text.len() > MAX_SOURCE_BYTES {
        return Err("The active file exceeds the 1 MiB limit for React refactoring.".into());
    }
    let offset = |index| {
        source
            .text
            .get(..index)
            .map(|prefix| prefix.encode_utf16().count())
            .ok_or("The editor selection falls outside the active source text.")
    };
    let request = serde_json::json!({
        "action": match action {
            Action::ToFunction => "toFunction",
            Action::ToClass => "toClass",
            Action::Extract => "extract",
        },
        "file": source.path.to_str().ok_or("The active file path needs to be valid UTF-8.")?,
        "root": source.root.to_str().ok_or("The project path needs to be valid UTF-8.")?,
        "source": source.text,
        "start": offset(source.selection.start)?,
        "end": offset(source.selection.end)?,
        "name": inputs.name.trim(),
    });
    let bytes = run_transform(&source.root, &request, cancel, TRANSFORM)
        .map_err(|error| format!("Couldn’t run React refactoring with Node.js. {error}"))?;
    match serde_json::from_slice::<Response>(&bytes) {
        Ok(Response::Success { text }) => Ok(Plan {
            text,
            creates: Vec::new(),
        }),
        Ok(Response::Refused { error }) => Err(error),
        Err(_) => Err("The React refactoring tool returned an invalid response.".into()),
    }
}

pub(super) fn run_transform(
    root: &Path,
    request: &serde_json::Value,
    cancel: &AtomicBool,
    script: &str,
) -> io::Result<Vec<u8>> {
    let interrupted =
        || io::Error::new(io::ErrorKind::Interrupted, "The refactoring was cancelled.");
    if cancel.load(Ordering::Relaxed) {
        return Err(interrupted());
    }
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(&mut input, request)?;
    input.rewind()?;

    let mut response = tempfile::tempfile()?;
    let mut diagnostics = tempfile::tempfile()?;
    let mut command = Command::new("node");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .current_dir(root)
        .env_remove("NODE_OPTIONS")
        .args(["--max-old-space-size=256", "-e", script])
        .stdin(input)
        .stdout(Stdio::from(response.try_clone()?))
        .stderr(Stdio::from(diagnostics.try_clone()?))
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            break Err(interrupted());
        }
        if Instant::now() >= deadline {
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The parser timed out.",
            ));
        }
        match crate::runner::observe_exit(&mut child) {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(error) => break Err(error),
        }
    };
    if status.is_err() {
        let _ = crate::runner::terminate(&mut child);
        let _ = child.wait();
    }
    let status = status?;
    if !status.success() {
        diagnostics.rewind()?;
        let mut message = String::new();
        let _ = diagnostics.take(4096).read_to_string(&mut message);
        return Err(io::Error::other(if message.trim().is_empty() {
            format!("The parser exited with {status}.")
        } else {
            message.trim().to_owned()
        }));
    }
    response.rewind()?;
    let mut bytes = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(io::Error::other("The parser response exceeded 8 MiB."));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{plan as prepare, *};

    fn plan(action: Action, source: &Source, inputs: &Inputs) -> Result<Plan, String> {
        prepare(action, source, inputs, &AtomicBool::new(false))
    }

    fn source(file: &str, text: &str, selected: &str, whole: bool) -> Source {
        let root = std::env::current_dir().unwrap();
        let start = text.find(selected).unwrap();
        Source {
            path: root.join(file),
            root,
            text: text.into(),
            selection: start..start + if whole { selected.len() } else { 0 },
        }
    }

    fn inputs(name: &str) -> Inputs {
        Inputs {
            name: name.into(),
            details: String::new(),
        }
    }

    #[test]
    fn checks_language_and_editor_selection_before_starting_node() {
        let plain_ts = source("file.ts", "😀", "😀", false);
        assert!(available(Action::ToFunction, &plain_ts));
        assert!(!available(Action::Extract, &plain_ts));
        assert!(
            prepare(
                Action::ToClass,
                &plain_ts,
                &inputs(""),
                &AtomicBool::new(true)
            )
            .err()
            .unwrap()
            .contains("cancelled")
        );
        let mut bad = plain_ts;
        bad.selection = 1..1;
        assert!(
            plan(Action::ToClass, &bad, &inputs(""))
                .err()
                .unwrap()
                .contains("selection")
        );
    }

    #[test]
    #[ignore = "requires Node.js and the project TypeScript package (or NODE_PATH)"]
    fn converts_component_props_children_and_exports_in_both_directions() {
        let text = concat!(
            "'use client';\r\n",
            "import { Component as Base } from 'react';\r\n",
            "type Props = { label: string; children?: string };\r\n",
            "export class Card extends Base<Props> {\r\n",
            "  render() { return <article title=\"🎨\">{this.props.label}{this.props.children}</article>; }\r\n",
            "}\r\n",
        );
        let original = source("card.tsx", text, "this.props.children", false);
        let converted = plan(Action::ToFunction, &original, &inputs("")).unwrap();
        assert!(converted.text.contains("export function Card("));
        assert!(converted.text.contains(": Readonly<Props>"));
        assert!(!converted.text.contains("this.props"));
        assert!(converted.text.contains(".children}"));
        assert!(converted.text.contains("'use client';\r\n"));
        assert!(converted.creates.is_empty());

        let arrow = concat!(
            "'use client';\n",
            "type Props = { label: string; children?: string };\n",
            "export const Card = ({ label, children }: Props) => <article>{label}{children}</article>;\n",
        );
        let original = source("card.tsx", arrow, "=>", false);
        let converted = plan(Action::ToClass, &original, &inputs("")).unwrap();
        assert!(converted.text.starts_with("'use client';\nimport"));
        assert!(converted.text.contains("export class Card extends"));
        assert!(converted.text.contains("<Props>"));
        assert!(
            converted
                .text
                .contains("const { label, children } = this.props;")
        );
        assert!(
            converted
                .text
                .contains("<article>{label}{children}</article>")
        );

        let shorthand = "import React from 'react'; export const Card = props => <article data={format({props})} />;";
        let original = source("card.jsx", shorthand, "data", false);
        let converted = plan(Action::ToClass, &original, &inputs("")).unwrap();
        assert!(converted.text.contains("const props = this.props;"));
    }

    #[test]
    #[ignore = "requires Node.js and the project TypeScript package (or NODE_PATH)"]
    fn extracts_selected_jsx_with_typed_captures_and_preserves_its_key() {
        let jsx = "<span key={id}>{label}{count}</span>";
        let text = format!(
            "const moduleName = '🌳';\nexport function List({{ id, label }}: {{ id: string; label: string }}) {{\n  const count = 42;\n  return <section>{jsx}{{moduleName}}</section>;\n}}\n"
        );
        let original = source("list.tsx", &text, jsx, true);
        let changed = plan(Action::Extract, &original, &inputs("Detail")).unwrap();
        assert!(changed.text.contains("<Detail key={id}"));
        assert_eq!(changed.text.matches("key={id}").count(), 1);
        assert!(changed.text.contains("label={label}"));
        assert!(changed.text.contains("count={count}"));
        assert!(changed.text.contains("label: string"));
        assert!(changed.text.contains("count: 42"));
        assert!(changed.text.contains("function Detail("));
        assert!(changed.creates.is_empty());
    }

    #[test]
    #[ignore = "requires Node.js and the project TypeScript package (or NODE_PATH)"]
    fn refuses_state_hooks_reassigned_captures_and_root_spreads() {
        let class = "import React from 'react'; class Card extends React.Component { state = {}; render() { return <span/>; } }";
        let original = source("card.jsx", class, "render", false);
        assert!(
            plan(Action::ToFunction, &original, &inputs(""))
                .err()
                .unwrap()
                .contains("state")
        );

        let hooks = "import { useState as state } from 'react'; export function Card() { const n = state(); return <span/>; }";
        let original = source("card.jsx", hooks, "return", false);
        assert!(
            plan(Action::ToClass, &original, &inputs(""))
                .err()
                .unwrap()
                .contains("Hooks")
        );

        let refs = "import React from 'react'; export function Card({ ref }) { return <input ref={ref} />; }";
        let original = source("card.jsx", refs, "return", false);
        assert!(
            plan(Action::ToClass, &original, &inputs(""))
                .err()
                .unwrap()
                .contains("reserved ref prop")
        );

        let captures = "function Card() { let id = 'x'; return <span>{id}</span>; }";
        let original = source("card.jsx", captures, "<span>{id}</span>", true);
        assert!(
            plan(Action::Extract, &original, &inputs("Detail"))
                .err()
                .unwrap()
                .contains("const binding")
        );

        let spread = "function Card(props) { return <span {...props} />; }";
        let original = source("card.jsx", spread, "<span {...props} />", true);
        assert!(
            plan(Action::Extract, &original, &inputs("Detail"))
                .err()
                .unwrap()
                .contains("prop spreads")
        );
    }
}
