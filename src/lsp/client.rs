use super::{
    Connection, Position, Span, TextEdit, file_path, file_uri,
    install::{Install, Installed, Recipe},
    languages::{self, Language, Server, Settings},
    refactoring::{Preview, needs_review},
};
use crate::editor::{Document, Editor};
use eframe::egui;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct Client {
    root: PathBuf,
    settings: Result<Settings, String>,
    sessions: BTreeMap<String, Result<Session, String>>,
    installs: BTreeMap<String, Install>,
    installed: BTreeMap<String, Installed>,
    install_errors: BTreeMap<String, String>,
    python_interpreter: Option<PathBuf>,
    file_languages: BTreeMap<PathBuf, Option<Language>>,
    suspended: bool,
    allow_installs: bool,
}

struct Session {
    connection: Connection,
    config: Server,
    capabilities: Value,
    started: Instant,
    ready: bool,
    serial: u64,
    documents: HashMap<String, Synced>,
    pending: HashMap<u64, Pending>,
    diagnostics: HashMap<String, Vec<Value>>,
    error: Option<String>,
    quiescent: Option<bool>,
    status: Option<String>,
}

enum StartError {
    Missing(String),
    Failed(String),
}

struct Synced {
    revision: u64,
    saved_revision: u64,
    version: u64,
    end: Position,
}

struct Pending {
    start: Instant,
    purpose: Purpose,
}

enum Purpose {
    Initialize,
    Editor,
    Vue { id: Value, nested: bool },
    Diagnostics { uri: String, version: u64 },
    Command { revision: u64, preview: bool },
}

pub struct Reply {
    pub server: String,
    pub id: u64,
    pub result: Result<Value, String>,
}

pub enum Event {
    Reply(Reply),
    Notice(String),
    Preview {
        server: String,
        edit: Value,
        id: Option<Value>,
    },
}

impl Client {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            settings: Settings::load(),
            sessions: BTreeMap::new(),
            installs: BTreeMap::new(),
            installed: BTreeMap::new(),
            install_errors: BTreeMap::new(),
            python_interpreter: None,
            file_languages: BTreeMap::new(),
            suspended: false,
            allow_installs: true,
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn benchmark_servers(&mut self, script: &str) {
        self.allow_installs = false;
        let mut settings = Settings::default();
        for key in ["rust", "python"] {
            settings.servers.insert(
                key.into(),
                Server {
                    command: vec!["python3".into(), "-I".into(), "-c".into(), script.into()],
                    ..Default::default()
                },
            );
        }
        self.settings = Ok(settings);
    }

    pub fn set_python_interpreter(&mut self, interpreter: Option<PathBuf>) -> bool {
        if self.python_interpreter == interpreter {
            return false;
        }
        self.python_interpreter = interpreter;
        self.sessions.remove("python");
        true
    }

    pub fn restart(&mut self) {
        self.sessions.clear();
        self.installed.clear();
        self.install_errors.clear();
        self.settings = Settings::load();
        self.installs.retain(|key, _| {
            self.settings
                .as_ref()
                .is_ok_and(|settings| !settings.has_override(key))
        });
    }

    pub fn set_file_languages(&mut self, languages: BTreeMap<PathBuf, Option<Language>>) -> bool {
        if self.file_languages == languages {
            return false;
        }
        self.file_languages = languages;
        self.sessions.clear();
        true
    }

    pub(crate) fn set_install_permission(&mut self, allowed: bool) {
        self.allow_installs = allowed;
        if !allowed {
            self.installs.clear();
        }
    }
    pub(crate) fn activity(&self) -> (usize, usize) {
        (
            self.sessions.values().filter(|s| s.is_ok()).count(),
            self.installs.len(),
        )
    }
    pub fn set_suspended(&mut self, suspended: bool) -> bool {
        if self.suspended == suspended {
            return false;
        }
        self.suspended = suspended;
        if suspended {
            self.sessions.clear();
            self.installs.clear();
        }
        true
    }

    pub fn language(&self, path: &Path) -> Option<Language> {
        if self.suspended || !path.starts_with(&self.root) {
            return None;
        }
        if let Some(language) = self.file_languages.get(path) {
            return language.clone();
        }
        self.settings.as_ref().ok()?.language(path, &self.root)
    }

    pub fn companion(&self, key: &str) -> Option<&'static str> {
        match key {
            "vue" => Some("typescript"),
            "angular" | "django" => Some("html"),
            "typescript" if self.root.join("angular.json").is_file() => Some("angular"),
            _ => None,
        }
    }

    pub fn status(&self, key: Option<&str>) -> String {
        if let Err(error) = &self.settings {
            return error.clone();
        }
        if let Some(key) = key {
            if let Some((_, error)) = self.install_error(key) {
                return error.into();
            }
            if let Some(install) = self.installs.get(key).or_else(|| {
                self.companion(key)
                    .and_then(|companion| self.installs.get(companion))
            }) {
                return format!("Installing {}…", install.name());
            }
        }
        let Some((key, result)) = key.and_then(|key| self.sessions.get_key_value(key)) else {
            return "Code intelligence".into();
        };
        match result {
            Err(error) => error.clone(),
            Ok(session) if session.error.is_some() => session.error.clone().unwrap_or_default(),
            Ok(session) if !session.ready => format!("Starting {key} language server…"),
            Ok(session) if session.status.is_some() => session.status.clone().unwrap_or_default(),
            Ok(_)
                if key == "vue"
                    && self.sessions.get("typescript").is_some_and(|session| {
                        session
                            .as_ref()
                            .map_or(true, |session| session.error.is_some())
                    }) =>
            {
                "Vue template support · TypeScript server unavailable".into()
            }
            Ok(_) => "Code intelligence".into(),
        }
    }

    pub fn installations(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.installs.values().map(Install::name)
    }

    pub fn install_error<'a>(&'a self, key: &'a str) -> Option<(&'a str, &'a str)> {
        self.install_errors
            .get(key)
            .map(|error| (key, error.as_str()))
            .or_else(|| {
                let companion = self.companion(key)?;
                Some((companion, self.install_errors.get(companion)?.as_str()))
            })
    }

    pub fn retry_install(&mut self, key: &str) {
        self.install_errors.remove(key);
    }

    fn begin_install(&mut self, key: &str, recipe: Recipe) {
        if !self.allow_installs {
            self.install_errors.insert(key.into(),"Automatic installation disabled by Project Trust. Install manually or change permissions and reopen.".into());
            return;
        }
        match Install::start(recipe, &self.root) {
            Ok(install) => {
                self.installs.insert(key.into(), install);
            }
            Err(error) => {
                self.install_errors.insert(
                    key.into(),
                    format!("Couldn’t install {}. {error}", recipe.name()),
                );
            }
        }
    }

    fn finish_installations(&mut self) -> bool {
        let completed: Vec<_> = self
            .installs
            .iter()
            .filter_map(|(key, install)| Some((key.clone(), install.name(), install.outcome()?)))
            .collect();
        let mut reconfigure_typescript = false;
        for (key, name, outcome) in completed {
            self.installs.remove(&key);
            match outcome {
                Ok(directory) => {
                    if key == "vue"
                        && self
                            .settings
                            .as_ref()
                            .is_ok_and(|settings| !settings.has_override("typescript"))
                    {
                        // The companion must be initialized with the installed Vue plugin.
                        reconfigure_typescript = self.sessions.remove("typescript").is_some();
                        self.install_errors.remove("typescript");
                        self.installs.remove("typescript");
                    }
                    self.installed.insert(key, directory);
                }
                Err(error) => {
                    self.install_errors
                        .insert(key, format!("Couldn’t install {name}. {error}"));
                }
            }
        }
        reconfigure_typescript
    }

    fn start_server(&mut self, key: &str, ctx: &egui::Context) {
        if self.suspended
            || self.sessions.contains_key(key)
            || self.installs.contains_key(key)
            || self.install_errors.contains_key(key)
        {
            return;
        }
        let Ok(settings) = &self.settings else { return };
        let installed = self.installed.get(key);
        let vue = self.installed.get("vue");
        let mut server = settings.server(key, &self.root, installed, vue);
        if key == "python"
            && let Some(interpreter) = &self.python_interpreter
        {
            server.set_python_interpreter(interpreter);
        }
        let mut result = Session::start(&self.root, server, key, ctx);
        if matches!(result, Err(StartError::Missing(_)))
            && !settings.has_override(key)
            && installed.is_none()
        {
            if key == "typescript" && vue.is_some() {
                let server = settings.server(key, &self.root, vue, vue);
                result = Session::start(&self.root, server, key, ctx);
            } else if !self.installed.contains_key(key)
                && let Some(recipe) = Recipe::for_server(key)
                && self.root.is_dir()
            {
                self.begin_install(key, recipe);
                return;
            }
        }
        self.sessions.insert(
            key.into(),
            result.map_err(|error| match error {
                StartError::Missing(message) | StartError::Failed(message) => message,
            }),
        );
    }

    pub fn supported(&self, key: &str, capability: &str) -> bool {
        self.session(key)
            .is_some_and(|session| session.supports(capability))
    }

    pub fn completion_trigger(&self, key: &str, ch: char) -> bool {
        let mut bytes = [0; 4];
        let trigger: &str = ch.encode_utf8(&mut bytes);
        self.session(key).is_some_and(|session| {
            session.capabilities["completionProvider"]["triggerCharacters"]
                .as_array()
                .is_some_and(|characters| characters.iter().any(|value| value == trigger))
        })
    }

    #[cfg(all(test, unix))]
    pub fn quiescent(&self, key: &str) -> bool {
        self.session(key)
            .is_some_and(|session| session.quiescent == Some(true))
    }

    pub fn rename_prepare(&self, key: &str) -> bool {
        self.option(key, "renameProvider", "prepareProvider")
    }

    pub fn completion_resolve(&self, key: &str) -> bool {
        self.option(key, "completionProvider", "resolveProvider")
    }

    pub fn code_action_resolve(&self, key: &str) -> bool {
        self.option(key, "codeActionProvider", "resolveProvider")
    }

    pub(crate) fn file_rename_filters(&self, key: &str) -> &[Value] {
        self.session(key)
            .filter(|session| session.ready && session.error.is_none())
            .and_then(|session| {
                session.capabilities["workspace"]["fileOperations"]["willRename"]["filters"]
                    .as_array()
            })
            .map_or(&[], Vec::as_slice)
    }

    fn option(&self, key: &str, capability: &str, option: &str) -> bool {
        self.session(key)
            .is_some_and(|session| session.capabilities[capability][option] == true)
    }

    pub fn request(&mut self, key: &str, method: &str, params: Value) -> Option<u64> {
        let session = self.session_mut(key)?;
        (session.ready && session.error.is_none())
            .then(|| session.request(method, params, Purpose::Editor))
            .flatten()
    }

    pub fn cancel(&mut self, key: &str, id: u64) {
        if let Some(session) = self.session_mut(key)
            && session.pending.remove(&id).is_some()
        {
            session.notify("$/cancelRequest", json!({"id": id}));
        }
    }

    pub fn execute(
        &mut self,
        key: &str,
        command: &Value,
        revision: u64,
        preview: bool,
    ) -> Result<(), String> {
        let session = self.session_mut(key).ok_or("Language server unavailable")?;
        let name = command["command"]
            .as_str()
            .ok_or("Invalid code-action command")?;
        let known = session.capabilities["executeCommandProvider"]["commands"]
            .as_array()
            .is_some_and(|commands| commands.iter().any(|command| command == name));
        if !known {
            return Err(format!(
                "Language server did not register the command {name}"
            ));
        }
        session.request(
            "workspace/executeCommand",
            json!({"command": name, "arguments": command["arguments"].as_array().cloned().unwrap_or_default()}),
            Purpose::Command { revision, preview },
        ).ok_or("Could not run code action")?;
        Ok(())
    }

    pub fn sync(&mut self, editor: &Editor, ctx: &egui::Context) -> bool {
        let reconfigured_typescript = self.finish_installations();
        let mut routes = BTreeMap::<String, Vec<(&Document, String)>>::new();
        for document in editor.documents() {
            if let Some(language) = self.language(&document.path) {
                if let Some(companion) = self.companion(&language.key) {
                    let id = if companion == "html" {
                        "html"
                    } else {
                        language.id.as_str()
                    };
                    routes
                        .entry(companion.into())
                        .or_default()
                        .push((document, id.into()));
                }
                routes
                    .entry(language.key)
                    .or_default()
                    .push((document, language.id));
            }
        }
        if routes.contains_key("vue") {
            self.start_server("vue", ctx);
        }
        for key in routes.keys().filter(|key| key.as_str() != "vue") {
            if key == "typescript" && self.installs.contains_key("vue") {
                continue;
            }
            self.start_server(key, ctx);
        }
        if !self.installs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let typescript_starting = self.installs.contains_key("typescript")
            || self
                .session("typescript")
                .is_some_and(|session| !session.ready && session.error.is_none());
        for (key, session) in &mut self.sessions {
            if key == "vue" && typescript_starting {
                continue;
            }
            if let Ok(session) = session
                && session.ready
                && session.error.is_none()
            {
                let docs = routes.get(key).map_or(&[][..], Vec::as_slice);
                session.sync(docs);
            }
        }
        reconfigured_typescript
    }

    pub fn poll(&mut self, editor: &mut Editor, ctx: &egui::Context) -> Vec<Event> {
        if self
            .settings
            .as_ref()
            .is_ok_and(|settings| !settings.has_override("rust"))
            && !self.installed.contains_key("rust")
            && self
                .session("rust")
                .is_some_and(Session::rustup_missing_analyzer)
        {
            self.sessions.remove("rust");
            self.begin_install("rust", Recipe::Rustup);
        }
        let mut events = Vec::new();
        let mut vue_requests = Vec::new();
        let mut vue_responses = Vec::new();
        for (key, session) in &mut self.sessions {
            let Ok(session) = session else { continue };
            if session.error.is_some() {
                continue;
            }
            if !session.ready && session.started.elapsed() > Duration::from_secs(30) {
                session.error = Some("Language server initialization timed out".into());
            }
            for _ in 0..128 {
                let Some(message) = session.connection.receive() else {
                    break;
                };
                let message = match message {
                    Ok(message) => message,
                    Err(error) => {
                        let detail = session.connection.error_detail().unwrap_or(error);
                        session.error = Some(format!("{}: {detail}", session.program()));
                        session.diagnostics.clear();
                        if key == "rust" && !session.ready {
                            ctx.request_repaint_after(Duration::from_millis(100));
                        }
                        break;
                    }
                };
                if let Some(method) = message["method"].as_str() {
                    let params = &message["params"];
                    if method == "tsserver/request" && key == "vue" {
                        // Different Vue versions use either a tuple or a list of tuples.
                        if params[0].is_array() {
                            vue_requests.extend(
                                params
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .cloned()
                                    .map(|request| (request, true)),
                            );
                        } else {
                            vue_requests.push((params.clone(), false));
                        }
                    } else if method == "textDocument/publishDiagnostics" {
                        session.publish(params);
                    } else if method == "experimental/serverStatus" {
                        session.quiescent = params["quiescent"].as_bool();
                        session.status =
                            params["message"].as_str().map(str::to_owned).or_else(|| {
                                (session.quiescent == Some(false))
                                    .then(|| "Indexing Rust project…".into())
                            });
                    } else if let Some(id) = message.get("id") {
                        if method == "workspace/applyEdit"
                            && let Some(preview) = session.current_command(editor)
                            && (preview || needs_review(&params["edit"]))
                        {
                            events.push(Event::Preview {
                                server: key.clone(),
                                edit: params["edit"].clone(),
                                id: Some(id.clone()),
                            });
                            continue;
                        }
                        session.answer(&self.root, editor, id, method, params);
                    }
                    continue;
                }
                let Some(id) = message["id"].as_u64() else {
                    continue;
                };
                let Some(pending) = session.pending.remove(&id) else {
                    continue;
                };
                let result = if let Some(error) = message.get("error") {
                    Err(error["message"]
                        .as_str()
                        .unwrap_or("Language server request failed")
                        .into())
                } else {
                    Ok(message["result"].clone())
                };
                match pending.purpose {
                    Purpose::Initialize => session.initialize(result),
                    Purpose::Editor => events.push(Event::Reply(Reply {
                        server: key.clone(),
                        id,
                        result,
                    })),
                    Purpose::Vue { id, nested } => {
                        let body = result.ok().and_then(|result| result.get("body").cloned());
                        vue_responses.push(vue_response(id, body, nested));
                    }
                    Purpose::Diagnostics { uri, version } => {
                        if session
                            .documents
                            .get(&uri)
                            .is_some_and(|doc| doc.version == version)
                            && let Ok(report) = result
                            && let Some(items) = report["items"].as_array()
                        {
                            session.diagnostics.insert(uri, items.clone());
                        }
                    }
                    Purpose::Command { revision, preview } => match result {
                        Err(error) => events.push(Event::Notice(error)),
                        Ok(edit)
                            if edit.get("changes").is_some()
                                || edit.get("documentChanges").is_some() =>
                        {
                            let result = if editor.revision == revision {
                                if preview || needs_review(&edit) {
                                    events.push(Event::Preview {
                                        server: key.clone(),
                                        edit,
                                        id: None,
                                    });
                                    continue;
                                }
                                session.apply_edit(&self.root, editor, &edit)
                            } else {
                                Err("The editor changed. Request the code edit again.".into())
                            };
                            match result {
                                Ok(0) => {}
                                Ok(count) => events.push(Event::Notice(format!(
                                    "Updated {count} files. Changes are unsaved."
                                ))),
                                Err(error) => events.push(Event::Notice(error)),
                            }
                        }
                        Ok(_) => {}
                    },
                }
            }
            session.pending.retain(|&id, pending| {
                if pending.start.elapsed() <= Duration::from_secs(30) {
                    return true;
                }
                match &pending.purpose {
                    Purpose::Editor => events.push(Event::Reply(Reply {
                        server: key.clone(),
                        id,
                        result: Err("Language server request timed out".into()),
                    })),
                    Purpose::Vue { id, nested } => {
                        vue_responses.push(vue_response(id.clone(), None, *nested))
                    }
                    Purpose::Command { .. } => {
                        events.push(Event::Notice("Code action timed out".into()))
                    }
                    _ => {}
                }
                false
            });
            if !session.ready || !session.pending.is_empty() {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        for (request, nested) in vue_requests {
            let id = request[0].clone();
            let sent = self.session_mut("typescript").filter(|session| session.ready)
                .and_then(|session| session.request(
                    "workspace/executeCommand",
                    json!({"command": "typescript.tsserverRequest", "arguments": [request[1], request[2]]}),
                    Purpose::Vue { id: id.clone(), nested },
                ));
            if sent.is_none() {
                vue_responses.push(vue_response(id, None, nested));
            }
        }
        if let Some(session) = self.session("vue") {
            for response in vue_responses {
                session.notify("tsserver/response", response);
            }
        }
        events
    }

    pub fn diagnostics(&self) -> impl Iterator<Item = (PathBuf, &Value)> {
        self.sessions
            .values()
            .filter_map(|session| session.as_ref().ok())
            .flat_map(|session| session.diagnostics.iter())
            .flat_map(|(uri, diagnostics)| {
                diagnostics
                    .iter()
                    .filter_map(move |diagnostic| Some((file_path(uri)?, diagnostic)))
            })
    }

    pub(crate) fn diagnostics_for(&self, path: &Path) -> impl Iterator<Item = &Value> {
        let uri = file_uri(path);
        self.sessions
            .values()
            .filter_map(|session| session.as_ref().ok())
            .filter_map(move |session| session.diagnostics.get(uri.as_deref()?))
            .flatten()
    }

    pub fn apply_edit(
        &self,
        key: &str,
        editor: &mut Editor,
        edit: &Value,
    ) -> Result<usize, String> {
        self.session(key)
            .ok_or("Language server unavailable")?
            .apply_edit(&self.root, editor, edit)
    }

    pub(crate) fn preview(
        &self,
        key: &str,
        editor: &Editor,
        edit: &Value,
    ) -> Result<std::sync::mpsc::Receiver<Result<Preview, String>>, String> {
        let session = self.session(key).ok_or("Language server unavailable")?;
        session.check_versions(edit)?;
        Preview::prepare(self.root.clone(), editor, edit)
    }

    pub(crate) fn finish_edit(&self, key: &str, id: &Value, result: Result<(), &str>) {
        if let Some(session) = self.session(key) {
            let result = match result {
                Ok(()) => json!({"applied": true}),
                Err(reason) => json!({"applied": false, "failureReason": reason}),
            };
            session.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
    }

    fn session(&self, key: &str) -> Option<&Session> {
        self.sessions.get(key)?.as_ref().ok()
    }

    fn session_mut(&mut self, key: &str) -> Option<&mut Session> {
        self.sessions.get_mut(key)?.as_mut().ok()
    }
}

impl Session {
    fn start(
        root: &Path,
        config: Server,
        key: &str,
        ctx: &egui::Context,
    ) -> Result<Self, StartError> {
        let fail = |message: &str| StartError::Failed(message.into());
        let (program, args) = config
            .command
            .split_first()
            .ok_or_else(|| fail("Configure a language server for this file type"))?;
        if Path::new(program).components().count() > 1 && !Path::new(program).is_absolute() {
            return Err(fail("Language server executable paths must be absolute"));
        }
        let mut command = languages::command(program);
        command.args(args).current_dir(root);
        let connection = Connection::spawn(command, ctx).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StartError::Missing(format!("Install {program} to enable code intelligence"))
            } else {
                StartError::Failed(format!("Could not start {program}: {error}"))
            }
        })?;
        let uri = file_uri(root).ok_or_else(|| fail("Invalid project path for language server"))?;
        let mut session = Self {
            connection,
            config,
            capabilities: Value::Null,
            started: Instant::now(),
            ready: false,
            serial: 0,
            documents: HashMap::new(),
            pending: HashMap::new(),
            diagnostics: HashMap::new(),
            error: None,
            quiescent: None,
            status: None,
        };
        let name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy();
        session.request("initialize", json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "Sill", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": uri,
            "workspaceFolders": [{"uri": uri, "name": name}],
            "initializationOptions": session.config.initialization_options,
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "experimental": {"serverStatusNotification": true},
                "workspace": {
                    "configuration": true,
                    "workspaceFolders": true,
                    "applyEdit": true,
                    "fileOperations": {"willRename": true},
                    "workspaceEdit": {"documentChanges": true, "resourceOperations": ["create", "rename", "delete"], "failureHandling": "transactional"}
                },
                "textDocument": {
                    "completion": {
                        "contextSupport": true,
                        "completionItem": {"documentationFormat": ["plaintext", "markdown"],
                            "snippetSupport": key == "css",
                            "insertReplaceSupport": true,
                            "labelDetailsSupport": true,
                            "resolveSupport": {"properties": ["documentation", "detail", "additionalTextEdits"]}},
                        "completionList": {"itemDefaults": ["editRange", "insertTextFormat", "data"]}
                    },
                    "hover": {"contentFormat": ["plaintext", "markdown"]},
                    "definition": {"linkSupport": true},
                    "typeDefinition": {"linkSupport": true},
                    "implementation": {"linkSupport": true},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "documentHighlight": {},
                    "selectionRange": {},
                    "callHierarchy": {},
                    "typeHierarchy": {},
                    "publishDiagnostics": {"versionSupport": true},
                    "rename": {"prepareSupport": true},
                    "codeAction": {
                        "codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["", "quickfix",
                            "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source",
                            "source.organizeImports"]}},
                        "resolveSupport": {"properties": ["edit", "command"]},
                        "dataSupport": true,
                        "disabledSupport": true
                    },
                    "inlayHint": {},
                    "diagnostic": {}
                }
            }
        }), Purpose::Initialize).ok_or_else(|| fail("Could not initialize language server"))?;
        Ok(session)
    }

    fn rustup_missing_analyzer(&self) -> bool {
        !self.ready
            && self.error.is_some()
            && self.connection.error_detail().is_some_and(|line| {
                line.contains("rust-analyzer")
                    && (line.contains("Unknown binary") || line.contains("is not installed for"))
            })
    }

    fn program(&self) -> &str {
        self.config
            .command
            .first()
            .map_or("Language server", String::as_str)
    }

    fn initialize(&mut self, result: Result<Value, String>) {
        match result {
            Ok(result) => {
                if result["capabilities"]["positionEncoding"]
                    .as_str()
                    .is_some_and(|encoding| encoding != "utf-16")
                {
                    self.error =
                        Some("Language server requires an unsupported position encoding".into());
                    return;
                }
                self.capabilities = result["capabilities"].clone();
                self.notify("initialized", json!({}));
                self.notify(
                    "workspace/didChangeConfiguration",
                    json!({"settings": self.config.settings}),
                );
                self.ready = true;
            }
            Err(error) => self.error = Some(format!("{}: {error}", self.program())),
        }
    }

    fn supports(&self, capability: &str) -> bool {
        self.ready
            && self.error.is_none()
            && match &self.capabilities[capability] {
                Value::Bool(enabled) => *enabled,
                Value::Object(_) => true,
                _ => false,
            }
    }

    fn send(&self, message: Value) -> bool {
        self.connection.send(message).is_ok()
    }

    fn notify(&self, method: &str, params: Value) -> bool {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn request(&mut self, method: &str, params: Value, purpose: Purpose) -> Option<u64> {
        self.serial += 1;
        let id = self.serial;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .then(|| {
                self.pending.insert(
                    id,
                    Pending {
                        start: Instant::now(),
                        purpose,
                    },
                );
                id
            })
    }

    fn answer(
        &mut self,
        root: &Path,
        editor: &mut Editor,
        id: &Value,
        method: &str,
        params: &Value,
    ) {
        let result = match method {
            "workspace/configuration" => {
                let sections = params["items"].as_array().into_iter().flatten();
                Value::Array(
                    sections
                        .map(|section| {
                            let settings = &self.config.settings;
                            match section["section"].as_str() {
                                Some(name) if !name.is_empty() => name
                                    .split('.')
                                    .fold(settings, |value, key| &value[key])
                                    .clone(),
                                _ => settings.clone(),
                            }
                        })
                        .collect(),
                )
            }
            "workspace/workspaceFolders" => {
                json!([{"uri": file_uri(root), "name": root.file_name()}])
            }
            "window/workDoneProgress/create" | "window/showMessageRequest" => Value::Null,
            "workspace/applyEdit" => {
                let authorized = self.current_command(editor).is_some();
                let applied = if authorized {
                    self.apply_edit(root, editor, &params["edit"])
                } else {
                    Err("No current user-requested code action".into())
                };
                match applied {
                    Ok(_) => json!({"applied": true}),
                    Err(reason) => json!({"applied": false, "failureReason": reason}),
                }
            }
            _ => {
                self.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not supported"}}));
                return;
            }
        };
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn current_command(&self, editor: &Editor) -> Option<bool> {
        self.pending
            .values()
            .filter_map(|pending| match pending.purpose {
                Purpose::Command { revision, preview } if revision == editor.revision => {
                    Some(preview)
                }
                _ => None,
            })
            .max()
    }

    fn check_versions(&self, edit: &Value) -> Result<(), String> {
        for change in edit["documentChanges"].as_array().into_iter().flatten() {
            let Some(version) = change["textDocument"]["version"].as_u64() else {
                continue;
            };
            let uri = change["textDocument"]["uri"]
                .as_str()
                .ok_or("Invalid document URI")?;
            if self
                .documents
                .get(uri)
                .is_none_or(|document| document.version != version)
            {
                return Err("Code edit targets an outdated document version".into());
            }
        }
        Ok(())
    }

    fn publish(&mut self, params: &Value) {
        let (Some(uri), Some(diagnostics)) =
            (params["uri"].as_str(), params["diagnostics"].as_array())
        else {
            return;
        };
        if let Some(version) = params["version"].as_u64()
            && self
                .documents
                .get(uri)
                .is_none_or(|document| document.version != version)
        {
            return;
        }
        if diagnostics.is_empty() {
            self.diagnostics.remove(uri);
        } else {
            self.diagnostics.insert(uri.into(), diagnostics.clone());
        }
    }

    fn sync(&mut self, documents: &[(&Document, String)]) {
        let uris: HashSet<_> = documents
            .iter()
            .filter_map(|(doc, _)| file_uri(&doc.path))
            .collect();
        let closed: Vec<_> = self
            .documents
            .keys()
            .filter(|uri| !uris.contains(*uri))
            .cloned()
            .collect();
        for uri in closed {
            if self.notify(
                "textDocument/didClose",
                json!({"textDocument": {"uri": uri}}),
            ) {
                self.documents.remove(&uri);
                self.diagnostics.remove(&uri);
            }
        }
        let sync = &self.capabilities["textDocumentSync"];
        let change = sync
            .as_u64()
            .or_else(|| sync["change"].as_u64())
            .unwrap_or(0);
        let send_save = sync["save"].is_object() || sync["save"] == true;
        let save_text = sync["save"]["includeText"] == true;
        let pull_diagnostics = self.supports("diagnosticProvider");
        for (doc, language) in documents {
            let Some(uri) = file_uri(&doc.path) else {
                continue;
            };
            let old = self.documents.get(&uri);
            let mut needs_diagnostics = false;
            if old.is_none_or(|old| old.revision != doc.revision) {
                self.serial += 1;
                let version = self.serial;
                let end = Position::at(&doc.text, doc.text.len());
                let sent = match old {
                    None => self.notify("textDocument/didOpen", json!({"textDocument": {
                        "uri": uri, "languageId": language, "version": version, "text": doc.text
                    }})),
                    Some(old) if change == 2 => self.notify("textDocument/didChange", json!({
                        "textDocument": {"uri": uri, "version": version},
                        "contentChanges": [{"range": Span { start: Position::default(), end: old.end }, "text": doc.text}]
                    })),
                    Some(_) if change == 1 => self.notify("textDocument/didChange", json!({
                        "textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": doc.text}]
                    })),
                    Some(_) => false,
                };
                if sent {
                    let saved_revision = old.map_or(doc.saved_revision, |old| old.saved_revision);
                    self.documents.insert(
                        uri.clone(),
                        Synced {
                            revision: doc.revision,
                            saved_revision,
                            version,
                            end,
                        },
                    );
                    self.diagnostics.remove(&uri);
                    needs_diagnostics = true;
                }
            }
            let Some(synced) = self.documents.get(&uri) else {
                continue;
            };
            if send_save && synced.saved_revision != doc.saved_revision {
                let mut params = json!({"textDocument": {"uri": uri}});
                if save_text {
                    params["text"] = json!(doc.text);
                }
                if self.notify("textDocument/didSave", params) {
                    self.documents
                        .get_mut(&uri)
                        .expect("synced document")
                        .saved_revision = doc.saved_revision;
                }
            }
            if pull_diagnostics && needs_diagnostics {
                let version = self.documents[&uri].version;
                self.request(
                    "textDocument/diagnostic",
                    json!({"textDocument": {"uri": uri}}),
                    Purpose::Diagnostics { uri, version },
                );
            }
        }
    }

    fn apply_edit(&self, root: &Path, editor: &mut Editor, edit: &Value) -> Result<usize, String> {
        let mut changes = BTreeMap::new();
        let mut add = |uri: &str, edits: &Value, version: Option<u64>| {
            if let Some(version) = version
                && self
                    .documents
                    .get(uri)
                    .is_none_or(|document| document.version != version)
            {
                return Err("Code edit targets an outdated document version".to_owned());
            }
            let path = file_path(uri).ok_or("Code edit targets a non-file URI")?;
            let edits: Vec<TextEdit> = serde_json::from_value(edits.clone())
                .map_err(|_| "Language server returned an invalid text edit")?;
            if changes.insert(path, edits).is_some() {
                return Err("Language server returned multiple edits for the same document".into());
            }
            Ok(())
        };
        if let Some(document_changes) = edit["documentChanges"].as_array() {
            for change in document_changes {
                let uri = change["textDocument"]["uri"]
                    .as_str()
                    .ok_or("This action requires creating, renaming or deleting files")?;
                add(
                    uri,
                    &change["edits"],
                    change["textDocument"]["version"].as_u64(),
                )?;
            }
        } else if let Some(document_changes) = edit["changes"].as_object() {
            for (uri, edits) in document_changes {
                add(uri, edits, None)?;
            }
        }
        editor
            .apply_edits(root, changes)
            .map_err(|error| error.to_string())
    }
}

fn vue_response(id: Value, body: Option<Value>, nested: bool) -> Value {
    let payload = json!([id, body]);
    if nested { json!([payload]) } else { payload }
}
