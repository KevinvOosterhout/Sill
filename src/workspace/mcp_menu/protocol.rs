use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};

const CONFIG_LIMIT: usize = 256 * 1024;
const DATA_LIMIT: usize = 4 * 1024 * 1024;
const LINE_LIMIT: usize = 768 * 1024;
const MAX_PAGES: u64 = 10;
const MAX_TOOLS: usize = 256;
const DEADLINE: Duration = Duration::from_secs(12);

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Server {
    #[serde(default, rename = "type")]
    transport: Option<String>,
    pub command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

pub(super) enum Entry {
    Stdio(Server),
    Other(String),
}

pub(super) struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Vec<String>,
}

pub(super) fn load_config(root: &Path) -> Result<BTreeMap<String, Entry>, String> {
    let path = root.join(".mcp.json");
    let path = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(format!("Couldn’t locate .mcp.json. {error}")),
    };
    if !path.starts_with(root) || !path.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err("Choose a regular .mcp.json file inside the project.".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take((CONFIG_LIMIT + 1) as u64).read_to_end(&mut bytes))
        .map_err(|error| format!("Couldn’t read .mcp.json. {error}"))?;
    if bytes.len() > CONFIG_LIMIT {
        return Err(".mcp.json exceeds 256 KiB.".into());
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("Invalid .mcp.json. {error}"))?;
    let servers = value["mcpServers"]
        .as_object()
        .ok_or("Add a mcpServers object to .mcp.json.")?;
    if servers.len() > 64 {
        return Err(".mcp.json defines more than 64 servers.".into());
    }
    if servers.keys().any(|name| {
        name.trim().is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control)
    }) {
        return Err("Use server names of 1–200 characters without control characters.".into());
    }
    Ok(servers
        .iter()
        .map(|(name, definition)| {
            let entry = if definition.get("url").is_some()
                || definition["type"]
                    .as_str()
                    .is_some_and(|kind| kind != "stdio")
            {
                Entry::Other("Select a local stdio server to list tools.".into())
            } else {
                match serde_json::from_value::<Server>(definition.clone()) {
                    Ok(server) if valid_server(&server) => Entry::Stdio(server),
                    _ => Entry::Other(
                        "Use a command string and optional args and env in this stdio entry."
                            .into(),
                    ),
                }
            };
            (name.clone(), entry)
        })
        .collect())
}

fn valid_server(server: &Server) -> bool {
    server
        .transport
        .as_deref()
        .is_none_or(|transport| transport == "stdio")
        && !server.command.trim().is_empty()
        && server.command.len() <= 4096
        && !server.command.chars().any(char::is_control)
        && server.args.len() <= 96
        && server.args.iter().all(|arg| !arg.contains('\0'))
        && server.env.len() <= 96
        && server.env.iter().all(|(name, value)| {
            !name.is_empty() && !name.contains(['=', '\0']) && !value.contains('\0')
        })
}

pub(super) fn list_tools(
    root: &Path,
    config: &Server,
    cancelled: &AtomicBool,
) -> Result<Vec<Tool>, String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err("Tool listing cancelled.".into());
    }
    let process = Process::start(root, config)?;
    let deadline = Instant::now() + DEADLINE;
    process.send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "Sill", "version": env!("CARGO_PKG_VERSION")}
        }
    }))?;
    let result = process.response(1, cancelled, deadline)?;
    let version = result["protocolVersion"].as_str().unwrap_or_default();
    if !matches!(
        version,
        "2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05"
    ) {
        return Err("The MCP server negotiated an unsupported protocol version.".into());
    }
    process.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
    if result["capabilities"]["tools"].is_null() {
        return Ok(Vec::new());
    }
    let mut tools = Vec::new();
    let mut seen = HashSet::new();
    let mut params = json!({});
    for page in 0..MAX_PAGES {
        let id = page + 2;
        process
            .send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/list", "params": params}))?;
        let result = process.response(id, cancelled, deadline)?;
        let entries = result["tools"]
            .as_array()
            .ok_or("The MCP tool list is missing its tools array.")?;
        if entries.len() > MAX_TOOLS.saturating_sub(tools.len()) {
            return Err("The MCP server listed more than 256 tools.".into());
        }
        for entry in entries {
            let name = entry["name"]
                .as_str()
                .filter(|name| !name.is_empty() && name.len() <= 300)
                .ok_or("An MCP tool is missing a valid name.")?
                .to_owned();
            let description = entry["description"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(4000)
                .collect();
            let parameters = entry["inputSchema"]["properties"].as_object().map_or_else(
                Vec::new,
                |properties| {
                    properties
                        .keys()
                        .take(24)
                        .map(|name| name.chars().take(160).collect())
                        .collect()
                },
            );
            tools.push(Tool {
                name,
                description,
                parameters,
            });
        }
        let Some(cursor) = result["nextCursor"].as_str() else {
            return Ok(tools);
        };
        if cursor.len() > 2048 || !seen.insert(cursor.to_owned()) {
            return Err("The MCP server sent an invalid pagination cursor.".into());
        }
        params = json!({"cursor": cursor});
    }
    Err("The MCP server returned too many tool list pages.".into())
}

struct Process {
    child: Child,
    input: Option<SyncSender<Value>>,
    messages: Receiver<Result<Value, String>>,
}

impl Process {
    fn start(root: &Path, server: &Server) -> Result<Self, String> {
        let program = Path::new(&server.command);
        let program = if program.is_relative() && program.components().count() > 1 {
            root.join(program).into_os_string()
        } else {
            program.as_os_str().to_owned()
        };
        let mut command = Command::new(program);
        #[cfg(target_os = "macos")]
        crate::runner::add_macos_tool_paths(&mut command);
        command
            .current_dir(root)
            .args(&server.args)
            .envs(&server.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command
            .spawn()
            .map_err(|error| format!("Couldn’t start the MCP program. {error}"))?;
        let (write_tx, write_rx) = mpsc::sync_channel::<Value>(24);
        let (read_tx, read_rx) = mpsc::sync_channel(16);
        let mut process = Self {
            child,
            input: Some(write_tx),
            messages: read_rx,
        };
        let stdout = process
            .child
            .stdout
            .take()
            .ok_or("Couldn’t open MCP output.")?;
        let mut stdin = process
            .child
            .stdin
            .take()
            .ok_or("Couldn’t open MCP input.")?;
        std::thread::Builder::new()
            .name("sill-mcp-stdio-in".into())
            .spawn(move || {
                for message in write_rx {
                    if serde_json::to_writer(&mut stdin, &message).is_err()
                        || stdin.write_all(b"\n").is_err()
                        || stdin.flush().is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        std::thread::Builder::new()
            .name("sill-mcp-stdio-out".into())
            .spawn(move || read_messages(stdout, &read_tx))
            .map_err(|error| error.to_string())?;
        Ok(process)
    }

    fn send(&self, message: Value) -> Result<(), String> {
        self.input
            .as_ref()
            .ok_or("The MCP input pipe closed.")?
            .try_send(message)
            .map_err(|_| "The MCP input pipe is blocked or closed.".into())
    }

    fn response(
        &self,
        id: u64,
        cancelled: &AtomicBool,
        deadline: Instant,
    ) -> Result<Value, String> {
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err("Tool listing cancelled.".into());
            }
            if Instant::now() >= deadline {
                return Err("The MCP program timed out while listing tools.".into());
            }
            let message = match self.messages.recv_timeout(Duration::from_millis(32)) {
                Ok(result) => result?,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The MCP program closed its output before replying.".into());
                }
            };
            if message["jsonrpc"].as_str() != Some("2.0") {
                return Err("The MCP program sent an invalid JSON-RPC response.".into());
            }
            if let Some(method) = message["method"].as_str() {
                if let Some(request_id) = message
                    .get("id")
                    .filter(|value| value.is_string() || value.is_number())
                {
                    self.send(if method == "ping" {
                        json!({"jsonrpc": "2.0", "id": request_id, "result": {}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "Method not available"}})
                    })?;
                }
                continue;
            }
            if message["id"].as_u64() == Some(id) {
                if let Some(error) = message.get("error") {
                    let code = error["code"].as_i64().unwrap_or(-1);
                    return Err(format!(
                        "The MCP server rejected the request (JSON-RPC error {code})."
                    ));
                }
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| "The MCP response is missing its result.".into());
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.input = None;
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(self.child.id()) {
            // The unreaped child leads the process group created for this request.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_messages(stdout: ChildStdout, sender: &SyncSender<Result<Value, String>>) {
    let mut read = BufReader::new(stdout);
    let mut total = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let result = read
            .by_ref()
            .take((LINE_LIMIT + 1) as u64)
            .read_until(b'\n', &mut line);
        match result {
            Ok(0) => break,
            Ok(amount) => {
                total += amount;
                if amount > LINE_LIMIT || total > DATA_LIMIT {
                    let _ = sender.send(Err("The MCP program exceeded its output limit.".into()));
                    break;
                }
                let message = serde_json::from_slice(&line)
                    .map_err(|error| format!("Expected JSON-RPC on standard output. {error}"));
                let failed = message.is_err();
                if sender.send(message).is_err() || failed {
                    break;
                }
            }
            Err(error) => {
                let _ = sender.send(Err(error.to_string()));
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn lists_a_local_stdio_servers_paginated_tools() -> Result<(), String> {
        let script = r#"
          IFS= read -r line && case "$line" in *\"initialize\"*) ;; *) exit 61 ;; esac
          printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}'
          IFS= read -r line && case "$line" in *notifications/initialized*) ;; *) exit 62 ;; esac
          IFS= read -r line && case "$line" in *tools/list*) ;; *) exit 63 ;; esac
          printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"first","inputSchema":{"properties":{"id":{"type":"number"}}}}],"nextCursor":"page2"}}'
          IFS= read -r line && case "$line" in *tools/list*page2*|*page2*tools/list*) ;; *) exit 64 ;; esac
          printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"second","description":"Another tool"}]}}'
        "#;
        let project = tempfile::tempdir().map_err(|error| error.to_string())?;
        let server = Server {
            transport: Some("stdio".into()),
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: BTreeMap::new(),
        };
        let tools = list_tools(project.path(), &server, &AtomicBool::new(false))?;
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "first");
        assert_eq!(tools[0].parameters, ["id"]);
        assert_eq!(tools[1].name, "second");
        Ok(())
    }
}
