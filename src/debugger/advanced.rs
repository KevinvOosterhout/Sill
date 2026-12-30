use quick_xml::{Reader, escape, events::Event};
use serde::Serialize;

const MAX_NATVIS_TYPES: usize = 96;
const MAX_NATVIS_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Over,
    Into,
    MyCode,
}

#[derive(Clone, Copy)]
pub(super) enum ThreadControl {
    Suspend,
    SuspendOthers,
    Resume,
}

pub(super) fn lldb_thread_command(thread: i64, control: ThreadControl) -> String {
    let operation = match control {
        ThreadControl::Suspend => "suspend",
        ThreadControl::SuspendOthers => "suspendOthers",
        ThreadControl::Resume => "resume",
    };
    lldb_command(serde_json::json!({"operation": operation, "thread": thread}))
}

pub(super) fn lldb_step_into(thread: i64) -> String {
    lldb_command(serde_json::json!({"operation": "stepInto", "thread": thread}))
}

fn lldb_command(parameters: serde_json::Value) -> String {
    let script = serde_json::to_string(include_str!("lldb_controls.py"))
        .expect("a string is JSON serializable");
    let payload =
        serde_json::to_string(&parameters.to_string()).expect("a string is JSON serializable");
    format!("`script exec({script}, {{'lldb': lldb, 'payload': {payload}}})")
}

pub(super) fn python_step_filter(my_code: bool) -> String {
    let state = if my_code { "True" } else { "False" };
    format!(
        "(lambda db: (db.get_use_libraries_filter(), db.set_use_libraries_filter({state}))[0])(__import__('_pydevd_bundle.pydevd_constants', fromlist=['get_global_debugger']).get_global_debugger())"
    )
}

#[derive(Serialize)]
pub(super) struct ReloadSource<'a> {
    pub path: &'a std::path::Path,
    pub source: &'a str,
}

pub(super) fn python_reload_expression(sources: &[ReloadSource<'_>]) -> Result<String, String> {
    const SCRIPT: &str = include_str!("reload.py");
    let payload = serde_json::to_string(sources).map_err(|error| error.to_string())?;
    let payload = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
    let script = serde_json::to_string(SCRIPT).map_err(|error| error.to_string())?;
    Ok(format!(
        "(lambda scope: (exec({script}, scope), scope['result'])[1])({{'payload': {payload}}})"
    ))
}

pub(super) fn natvis_to_lldb(source: &str) -> Result<(String, usize, usize), String> {
    if source.len() > MAX_NATVIS_BYTES {
        return Err("Choose a Natvis file no larger than 256 KiB.".into());
    }
    let mut reader = Reader::from_str(source);
    let mut depth = 0usize;
    let mut type_name = None;
    let mut summaries = std::collections::BTreeMap::new();
    let mut omitted = 0;
    let mut root = false;
    loop {
        match reader.read_event().map_err(|error| error.to_string())? {
            Event::Start(event) => {
                let name = event.local_name();
                match (depth, name.as_ref()) {
                    (0, b"AutoVisualizer") if !root => root = true,
                    (0, _) => return Err("Expected a Natvis AutoVisualizer document.".into()),
                    (1, b"Type") => {
                        type_name = event
                            .attributes()
                            .filter_map(Result::ok)
                            .find(|attribute| attribute.key.local_name().as_ref() == b"Name")
                            .and_then(|attribute| {
                                attribute
                                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                    .ok()
                            })
                            .filter(|value| !value.trim().is_empty() && value.len() <= 240)
                            .map(|value| value.into_owned());
                    }
                    (2, b"DisplayString") if type_name.is_some() => {
                        let unconditional = event.attributes().next().is_none();
                        let text = reader
                            .read_text(event.name())
                            .map_err(|error| error.to_string())?;
                        let text = text.decode().map_err(|error| error.to_string())?;
                        let mut format = None;
                        if unconditional && !text.contains('<') && text.len() <= 4096 {
                            let text =
                                escape::unescape(&text).map_err(|error| error.to_string())?;
                            format = display_string(&text);
                        }
                        if let Some(format) = format {
                            let name = type_name.as_ref().expect("display string belongs to Type");
                            summaries.entry(name.clone()).or_insert(format);
                            if summaries.len() > MAX_NATVIS_TYPES {
                                return Err(
                                    "Choose a Natvis file with up to 96 supported types.".into()
                                );
                            }
                        } else {
                            omitted += 1;
                        }
                        continue;
                    }
                    (1, _) | (2, _) => omitted += 1,
                    _ => {}
                }
                depth += 1;
            }
            Event::Empty(_) if depth == 0 => {
                return Err("Expected a Natvis AutoVisualizer document.".into());
            }
            Event::Empty(_) if depth <= 2 => omitted += 1,
            Event::End(event) => {
                depth = depth.saturating_sub(1);
                if depth == 1 && event.local_name().as_ref() == b"Type" {
                    type_name = None;
                }
            }
            Event::DocType(_) => return Err("Natvis document types are unsupported.".into()),
            Event::Eof => break,
            _ => {}
        }
    }
    if !root || depth != 0 || summaries.is_empty() {
        return Err("No supported unconditional DisplayString entries were found.".into());
    }
    let mut specifiers = Vec::new();
    for (name, format) in summaries {
        let any = name.contains('*');
        let name = if any {
            format!(
                "^{}$",
                name.split('*')
                    .map(regex::escape)
                    .collect::<Vec<_>>()
                    .join(".*")
            )
        } else {
            name
        };
        specifiers.push((name, any, format));
    }
    let count = specifiers.len();
    let command = lldb_command(serde_json::json!({"operation": "natvis", "summaries": specifiers}));
    Ok((command, count, omitted))
}

fn display_string(mut text: &str) -> Option<String> {
    static FIELD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^[A-Za-z_]\w*(?:(?:\.|->)[A-Za-z_]\w*|\[[0-9]{1,6}\])*$")
            .expect("static Natvis field grammar")
    });
    let mut result = String::new();
    while !text.is_empty() {
        if let Some(rest) = text.strip_prefix("{{") {
            result.push('{');
            text = rest;
        } else if let Some(rest) = text.strip_prefix("}}") {
            result.push('}');
            text = rest;
        } else if let Some(rest) = text.strip_prefix('{') {
            let (expression, rest) = rest.split_once('}')?;
            let (field, format) = expression.split_once(',').unwrap_or((expression, ""));
            let field = field.trim();
            if !FIELD.is_match(field) {
                return None;
            }
            let format = match format.trim() {
                "" => "",
                "x" | "h" => "%x",
                "d" => "%d",
                "s" => "%s",
                _ => return None,
            };
            result.push_str(&format!("${{var.{field}{format}}}"));
            text = rest;
        } else {
            let next = text.chars().next()?;
            if next == '}' || next.is_control() {
                return None;
            }
            if matches!(next, '$' | '\\') {
                result.push('\\');
            }
            result.push(next);
            text = &text[next.len_utf8()..];
        }
    }
    (!result.is_empty()).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Python 3 on PATH"]
    fn recompiles_function_bodies_without_rerunning_module_initializers() -> std::io::Result<()> {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("app.py");
        std::fs::write(
            &path,
            "counter = 7\ndef value(x):\n    return x + counter\nclass Box:\n    @staticmethod\n    def size():\n        return 2\n",
        )?;
        let source = "counter = 42\ndef value(x):\n    return x * counter\nclass Box:\n    @staticmethod\n    def size():\n        return 5\n";
        let expression = python_reload_expression(&[ReloadSource {
            path: &path,
            source,
        }])
        .unwrap();
        let mut command = Command::new("python3");
        command
            .args([
                "-c",
                concat!(
                    "import importlib.util, sys\n",
                    "spec = importlib.util.spec_from_file_location('fixture', sys.argv[1])\n",
                    "module = importlib.util.module_from_spec(spec)\n",
                    "sys.modules['fixture'] = module\n",
                    "spec.loader.exec_module(module)\n",
                    "saved_function = module.value\n",
                    "box = module.Box()\n",
                    "assert eval(sys.stdin.read()) == [2, 1, 0, 0]\n",
                    "assert module.counter == 7\n",
                    "assert saved_function is module.value and saved_function(3) == 21\n",
                    "assert box.size() == 5\n",
                ),
            ])
            .arg(&path)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(expression.as_bytes())?;
        let output = child.wait_with_output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires LLDB with Python scripting support on PATH"]
    fn lldb_accepts_translated_natvis_summaries() -> std::io::Result<()> {
        let (command, _, _) = natvis_to_lldb(
            r#"<AutoVisualizer><Type Name="Box"><DisplayString>size = {size}</DisplayString></Type></AutoVisualizer>"#,
        ).unwrap();
        let result = std::process::Command::new("lldb")
            .args([
                "--batch",
                "-o",
                command.trim_start_matches('`'),
                "-o",
                "type summary list",
            ])
            .output()?;
        let text = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            text.lines().any(|line| line.trim() == "SILL_NATVIS_OK"),
            "{text}"
        );
        assert!(text.contains("size = ${var.size}"), "{text}");
        Ok(())
    }

    #[test]
    fn natvis_converts_only_safe_unconditional_type_summaries() {
        let source = r#"<AutoVisualizer xmlns="http://schemas.microsoft.com/vstudio/debugger/natvis/2010"><Type Name="Box&lt;*&gt;"><DisplayString Condition="x">bad</DisplayString><DisplayString>Box {{size = {items[0],x}}}</DisplayString><Expand><Item Name="x">x</Item></Expand></Type></AutoVisualizer>"#;
        let (command, summaries, omitted) = natvis_to_lldb(source).unwrap();
        assert_eq!(summaries, 1);
        assert_eq!(omitted, 2);
        assert!(command.contains("${var.items[0]%x}"));
        assert!(natvis_to_lldb("<!DOCTYPE AutoVisualizer><AutoVisualizer/>").is_err());
        assert_eq!(display_string("{user(1)}"), None);
    }
}
