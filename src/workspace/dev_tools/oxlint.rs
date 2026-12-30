use crate::{
    lsp::{Connection, Position, Span, TextEdit, edited_text, file_uri},
    runner::RunConfig,
};
use eframe::egui;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

const FIX_ALL: &str = "source.fixAll.oxc";

pub(super) fn fix(
    config: &RunConfig,
    path: &Path,
    input: String,
    cancelled: &Receiver<()>,
    ctx: &egui::Context,
) -> Result<String, String> {
    let root = file_uri(&config.cwd).ok_or("Couldn’t create the Oxlint project URI.")?;
    let uri = file_uri(path).ok_or("Couldn’t create the Oxlint file URI.")?;
    let workspace_name = config
        .cwd
        .file_name()
        .unwrap_or(config.cwd.as_os_str())
        .to_string_lossy();
    let mut command = crate::lsp::languages::command(&config.program);
    command
        .args(&config.args)
        .current_dir(&config.cwd)
        .envs(&config.env);
    let server = Connection::spawn(command, ctx).map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(30);

    server.send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "rootUri": root,
            "workspaceFolders": [{"uri": root, "name": workspace_name}],
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "workspace": {"workspaceFolders": true},
            },
            "initializationOptions": {"settings": {"fixKind": "safe_fix", "run": "onType"}},
        }
    }))?;
    let initialized = receive(&server, cancelled, deadline, |msg| msg["id"] == 1)?;
    let capabilities = &response(&initialized)?["capabilities"];
    if capabilities["positionEncoding"]
        .as_str()
        .is_some_and(|encoding| encoding != "utf-16")
    {
        return Err("Oxlint did not negotiate UTF-16 positions.".into());
    }
    if !capabilities["codeActionProvider"]["codeActionKinds"]
        .as_array()
        .is_some_and(|kinds| kinds.iter().any(|kind| kind == FIX_ALL))
    {
        return Err("This Oxlint version does not support safe fix-all actions.".into());
    }

    server.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}))?;
    server.send(json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {
            "uri": uri, "languageId": language_id(path), "version": 1, "text": input
        }}
    }))?;

    // Oxlint computes its fix-all edits when linting the open buffer.
    let published = receive(&server, cancelled, deadline, |msg| {
        msg["method"] == "textDocument/publishDiagnostics" && msg["params"]["uri"] == uri
    })?;
    let diagnostics = published["params"]["diagnostics"]
        .as_array()
        .ok_or("Oxlint returned an invalid diagnostic report.")?;
    if diagnostics.is_empty() {
        return Ok(input);
    }

    server.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/codeAction",
        "params": {
            "textDocument": {"uri": uri},
            "range": Span { start: Position::default(), end: Position::at(&input, input.len()) },
            "context": {"diagnostics": diagnostics, "only": [FIX_ALL]},
        }
    }))?;
    let actions = receive(&server, cancelled, deadline, |msg| msg["id"] == 2)?;
    apply_fixes(response(&actions)?, &uri, input)
}

fn receive(
    server: &Connection,
    cancelled: &Receiver<()>,
    deadline: Instant,
    matches: impl Fn(&Value) -> bool,
) -> Result<Value, String> {
    loop {
        if Instant::now() >= deadline {
            return Err("Oxlint timed out waiting for the editor response.".into());
        }
        if !matches!(cancelled.try_recv(), Err(TryRecvError::Empty)) {
            return Err("The tool was stopped.".into());
        }
        if let Some(message) = server.receive() {
            let message = message.map_err(|error| server.error_detail().unwrap_or(error))?;
            if message["method"] == "window/showMessage" && message["params"]["type"] == 1 {
                return Err(message["params"]["message"]
                    .as_str()
                    .unwrap_or("Oxlint reported an error.")
                    .chars()
                    .take(2000)
                    .collect());
            }
            if matches(&message) {
                return Ok(message);
            }
            if let Some(id) = message
                .get("id")
                .filter(|_| message.get("method").is_some())
            {
                server.send(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "Unsupported request"}
                }))?;
            }
        } else if cancelled.recv_timeout(Duration::from_millis(8)) != Err(RecvTimeoutError::Timeout)
        {
            return Err("The tool was stopped.".into());
        }
    }
}

fn response(message: &Value) -> Result<&Value, String> {
    message.get("result").ok_or_else(|| {
        message["error"]["message"]
            .as_str()
            .unwrap_or("Oxlint returned an invalid response.")
            .chars()
            .take(2000)
            .collect()
    })
}

fn apply_fixes(actions: &Value, uri: &str, input: String) -> Result<String, String> {
    if actions.is_null() {
        return Ok(input);
    }
    let actions = actions
        .as_array()
        .ok_or("Oxlint returned invalid code actions.")?;
    let Some(action) = actions.iter().find(|action| action["kind"] == FIX_ALL) else {
        return Ok(input);
    };
    let changes = action["edit"]["changes"]
        .as_object()
        .filter(|changes| changes.len() == 1)
        .filter(|_| action["edit"].get("documentChanges").is_none())
        .and_then(|changes| changes.get(uri))
        .ok_or("Oxlint did not return an edit for just the active file.")?;
    let edits = Vec::<TextEdit>::deserialize(changes).map_err(|error| error.to_string())?;
    edited_text(&input, &edits)
        .ok_or_else(|| "Oxlint returned invalid or overlapping edits.".into())
}

fn language_id(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("ts" | "mts" | "cts") => "typescript",
        Some("tsx") => "typescriptreact",
        Some("jsx") => "javascriptreact",
        Some("vue") => "vue",
        Some("svelte") => "svelte",
        Some("astro") => "astro",
        _ => "javascript",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oxlint_applies_utf16_edits_to_only_the_requested_file() {
        let uri = "file:///test.js";
        let mut actions = json!([{
            "kind": FIX_ALL,
            "edit": {"changes": {uri: [{
                "range": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 9}},
                "newText": "let"
            }]}}
        }]);
        let input = "/*🧪*/var x = 1;";
        assert_eq!(
            apply_fixes(&actions, uri, input.into()).unwrap(),
            "/*🧪*/let x = 1;"
        );
        actions[0]["edit"]["changes"]["file:///other.js"] = json!([]);
        assert!(apply_fixes(&actions, uri, input.into()).is_err());
    }
}
