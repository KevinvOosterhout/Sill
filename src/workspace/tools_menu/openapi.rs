use crate::{
    editor::Document,
    theme::{self, dialog},
};
use eframe::egui;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const LIMIT: usize = 2 * 1024 * 1024;
const MAX_OPERATIONS: usize = 300;
const METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

#[derive(Clone)]
struct Api {
    base: String,
    operations: Vec<Operation>,
}

#[derive(Clone)]
struct Operation {
    label: String,
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Option<Value>,
}

enum Outcome {
    Loaded(Api),
    Reviewed(String),
    Created(PathBuf),
}

#[derive(Default)]
pub(super) struct State {
    root: Option<PathBuf>,
    spec: String,
    active: Option<(String, String)>,
    file: String,
    base: String,
    filter: String,
    api: Option<Api>,
    selected: BTreeSet<usize>,
    preview: Option<String>,
    pending: Option<Receiver<io::Result<Outcome>>>,
    error: Option<String>,
    created: Option<PathBuf>,
}

impl State {
    pub(super) fn is_open(&self) -> bool {
        self.root.is_some()
    }

    pub(super) fn working(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn take_created(&mut self) -> Option<PathBuf> {
        self.created.take()
    }

    pub(super) fn open(&mut self, root: &Path, active: Option<&Document>, ctx: &egui::Context) {
        let active: Option<(String, String)> = active
            .filter(|doc| {
                doc.path.starts_with(root)
                    && doc.text.len() <= LIMIT
                    && doc
                        .path
                        .extension()
                        .is_some_and(|ext| matches!(ext.to_str(), Some("json" | "yml" | "yaml")))
            })
            .map(|doc| {
                (
                    doc.path
                        .strip_prefix(root)
                        .unwrap_or(&doc.path)
                        .to_string_lossy()
                        .into(),
                    doc.text.clone(),
                )
            });
        let spec = active
            .as_ref()
            .map(|(path, _)| path.clone())
            .unwrap_or_default();
        *self = Self {
            root: Some(root.into()),
            file: "openapi.http".into(),
            spec,
            active,
            ..Self::default()
        };
        ctx.request_repaint();
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        task: impl FnOnce() -> io::Result<Outcome> + Send + 'static,
    ) {
        self.error = None;
        let (sender, receiver) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        match std::thread::Builder::new()
            .name("sill-openapi-import".into())
            .spawn(move || {
                let _ = sender.send(task());
                repaint.request_repaint_of(viewport);
            }) {
            Ok(_) => self.pending = Some(receiver),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context) {
        if let Some(result) = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(io::Error::other("The OpenAPI task stopped.")))
                }
                Err(TryRecvError::Empty) => None,
            })
        {
            self.pending = None;
            match result {
                Ok(Outcome::Loaded(api)) => {
                    self.base.clone_from(&api.base);
                    self.selected = (0..api.operations.len()).collect();
                    self.api = Some(api);
                }
                Ok(Outcome::Reviewed(preview)) => self.preview = Some(preview),
                Ok(Outcome::Created(path)) => {
                    self.created = Some(path);
                    self.root = None;
                    self.active = None;
                    return;
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let busy = self.working();
        let response = dialog::show(
            ctx,
            egui::Id::new("workspace-openapi-import"),
            680.0,
            |ui| {
                let close = ui
                    .add_enabled_ui(!busy, |ui| {
                        dialog::header(ui, "OpenAPI/Swagger Specification")
                    })
                    .inner;
                if busy {
                    ui.spinner();
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                let mut action = None;
                ui.add_enabled_ui(!busy, |ui| {
                    if let Some(preview) = &self.preview {
                        egui::ScrollArea::both().max_height(280.0).show(ui, |ui| {
                            ui.monospace(preview);
                        });
                        ui.add(
                            theme::text_field(&mut self.file)
                                .hint_text("New .http file (project path)")
                                .desired_width(f32::INFINITY)
                                .char_limit(4096),
                        );
                        dialog::footer(ui, |ui| {
                            if theme::primary_action(
                                ui,
                                !self.file.trim().is_empty(),
                                "Create HTTP File",
                            )
                            .clicked()
                            {
                                action = Some(UserAction::Create);
                            }
                            if ui.button("Back").clicked() {
                                action = Some(UserAction::Back);
                            }
                        });
                    } else if let Some(api) = &self.api {
                        ui.add(
                            theme::text_field(&mut self.base)
                                .hint_text("Base URL, e.g. https://api.example.com/v1")
                                .desired_width(f32::INFINITY)
                                .char_limit(2048),
                        );
                        ui.add(
                            theme::text_field(&mut self.filter)
                                .hint_text("Filter endpoints")
                                .desired_width(f32::INFINITY)
                                .char_limit(128),
                        );
                        let needle = self.filter.to_lowercase();
                        ui.horizontal(|ui| {
                            if ui.button("Select All").clicked() {
                                self.selected = (0..api.operations.len()).collect();
                            }
                            if ui.button("Clear Selection").clicked() {
                                self.selected.clear();
                            }
                        });
                        egui::ScrollArea::vertical()
                            .max_height(230.0)
                            .show(ui, |ui| {
                                for (index, item) in api.operations.iter().enumerate() {
                                    let name =
                                        format!("{} {} · {}", item.method, item.path, item.label);
                                    if !name.to_lowercase().contains(&needle) {
                                        continue;
                                    }
                                    let mut checked = self.selected.contains(&index);
                                    if ui.checkbox(&mut checked, name).changed() {
                                        if checked {
                                            self.selected.insert(index);
                                        } else {
                                            self.selected.remove(&index);
                                        }
                                    }
                                }
                            });
                        dialog::footer(ui, |ui| {
                            if theme::primary_action(
                                ui,
                                !self.selected.is_empty() && !self.base.trim().is_empty(),
                                "Review Requests",
                            )
                            .clicked()
                            {
                                action = Some(UserAction::Review);
                            }
                            if ui.button("Choose Specification…").clicked() {
                                action = Some(UserAction::Reset);
                            }
                        });
                    } else {
                        ui.label("Use a local OpenAPI 3 or Swagger 2 file in JSON or YAML.");
                        ui.add(
                            theme::text_field(&mut self.spec)
                                .hint_text("Specification path")
                                .desired_width(f32::INFINITY)
                                .char_limit(4096),
                        );
                        if dialog::footer(ui, |ui| {
                            theme::primary_action(
                                ui,
                                !self.spec.trim().is_empty(),
                                "Load Endpoints",
                            )
                            .clicked()
                        }) {
                            action = Some(UserAction::Load);
                        }
                    }
                });
                (close, action)
            },
        );
        if !busy && (response.inner.0 || response.should_close()) {
            self.root = None;
            self.active = None;
            return;
        }
        match response.inner.1 {
            Some(UserAction::Load) => {
                let input = self.spec.trim().to_owned();
                let text = self
                    .active
                    .as_ref()
                    .filter(|(path, _)| path == &input)
                    .map(|(_, text)| text.clone());
                self.start(ctx, move || {
                    let source = if let Some(text) = text {
                        text
                    } else {
                        super::read_text(&super::user_path(&root, &input))?
                    };
                    parse(&source, &root).map(Outcome::Loaded)
                });
            }
            Some(UserAction::Review) => {
                if let Some(api) = self.api.clone() {
                    let base = self.base.trim().to_owned();
                    let selected = self.selected.clone();
                    self.start(ctx, move || {
                        render(&api, &base, &selected).map(Outcome::Reviewed)
                    });
                }
            }
            Some(UserAction::Create) => {
                if let Some(preview) = self.preview.clone() {
                    let destination = super::user_path(&root, &self.file);
                    self.start(ctx, move || {
                        if destination
                            .extension()
                            .is_none_or(|ext| ext != "http" && ext != "rest")
                        {
                            return Err(io::Error::other("Choose a new .http or .rest file."));
                        }
                        let directory = destination
                            .parent()
                            .ok_or_else(|| io::Error::other("Choose a destination."))?
                            .canonicalize()?;
                        if !directory.starts_with(root) {
                            return Err(io::Error::other(
                                "Choose a destination inside this project.",
                            ));
                        }
                        let target = directory.join(destination.file_name().unwrap_or_default());
                        super::write_new(&target, preview.as_bytes())?;
                        Ok(Outcome::Created(target))
                    });
                }
            }
            Some(UserAction::Back) => {
                self.error = None;
                self.preview = None;
            }
            Some(UserAction::Reset) => {
                self.error = None;
                self.api = None;
            }
            None => (),
        }
    }
}

enum UserAction {
    Load,
    Review,
    Create,
    Back,
    Reset,
}

fn parse(text: &str, cwd: &Path) -> io::Result<Api> {
    if text.len() > LIMIT {
        return Err(io::Error::other("The OpenAPI file exceeds 2 MiB."));
    }
    let spec: Value = if text.trim_start().starts_with('{') {
        serde_json::from_str(text).map_err(io::Error::other)?
    } else {
        yaml_document(text, cwd)?
    };
    api(&spec)
}

fn yaml_document(text: &str, cwd: &Path) -> io::Result<Value> {
    let mut input = tempfile::tempfile()?;
    input.write_all(text.as_bytes())?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut diagnostics = tempfile::tempfile()?;
    let mut command = super::tool(cwd, Path::new("ruby"));
    command.env_remove("RUBYOPT").env_remove("RUBYLIB")
        .args(["--disable-gems", "-rjson", "-ryaml", "-e",
            "begin; puts JSON.generate(YAML.safe_load(STDIN.read, aliases: false)); rescue; warn 'Invalid or unsupported YAML. Use standard mappings and scalars without aliases.'; exit 1; end"])
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(diagnostics.try_clone()?));
    let mut child = command.spawn().map_err(|error| io::Error::other(format!(
        "Couldn’t load the YAML specification with Ruby. Install Ruby with its YAML library or use a JSON specification. {error}"
    )))?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < Duration::from_secs(8) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result
                    .err()
                    .unwrap_or_else(|| io::Error::other("The YAML parser timed out.")));
            }
        }
    };
    if !status.success() {
        diagnostics.rewind()?;
        let mut detail = String::new();
        diagnostics.take(4096).read_to_string(&mut detail)?;
        return Err(io::Error::other(format!(
            "Couldn’t parse the YAML specification. {}",
            detail.trim()
        )));
    }
    output.rewind()?;
    let mut bytes = Vec::new();
    output
        .take((LIMIT * 2 + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT * 2 {
        return Err(io::Error::other(
            "The decoded YAML specification exceeds 4 MiB.",
        ));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

fn resolved<'a>(root: &'a Value, mut value: &'a Value) -> Option<&'a Value> {
    for _ in 0..12 {
        let Some(reference) = value.get("$ref") else {
            return Some(value);
        };
        let pointer = reference.as_str()?.strip_prefix('#')?;
        if !pointer.starts_with('/') {
            return None;
        }
        value = root.pointer(pointer)?;
    }
    None
}

fn api(spec: &Value) -> io::Result<Api> {
    let swagger = spec["swagger"].as_str() == Some("2.0") || spec["swagger"].as_f64() == Some(2.0);
    if !swagger
        && !spec["openapi"]
            .as_str()
            .is_some_and(|version| version.starts_with("3."))
    {
        return Err(io::Error::other(
            "Choose an OpenAPI 3 or Swagger 2 document.",
        ));
    }
    let default_server = if swagger {
        swagger_server(spec)
    } else {
        server(&spec["servers"])
    };
    let paths = spec["paths"]
        .as_object()
        .ok_or_else(|| io::Error::other("The specification has no paths map."))?;
    let mut operations = Vec::new();
    for (path, entry) in paths {
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains(['?', '#'])
            || path.len() > 2048
            || path.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        {
            continue;
        }
        let Some(path_item) = resolved(spec, entry).and_then(Value::as_object) else {
            continue;
        };
        for method in METHODS {
            let Some(operation) = path_item
                .get(*method)
                .and_then(|value| resolved(spec, value))
                .filter(|value| value.is_object())
            else {
                continue;
            };
            if operations.len() >= MAX_OPERATIONS {
                return Err(io::Error::other(
                    "The specification has over 300 operations. Import a smaller specification.",
                ));
            }
            operations.push(compile_operation(spec, path, method, path_item, operation));
        }
    }
    if operations.is_empty() {
        return Err(io::Error::other(
            "The specification has no supported HTTP operations.",
        ));
    }
    Ok(Api {
        base: default_server.unwrap_or_default(),
        operations,
    })
}

fn server(servers: &Value) -> Option<String> {
    for server in servers.as_array()? {
        let mut url = server["url"].as_str()?.to_owned();
        if let Some(variables) = server["variables"].as_object() {
            for (name, value) in variables {
                if let Some(default) = value["default"].as_str() {
                    url = url.replace(&format!("{{{name}}}"), default);
                }
            }
        }
        if valid_base(&url) {
            return Some(url);
        }
    }
    None
}

fn swagger_server(spec: &Value) -> Option<String> {
    let schemes = spec["schemes"].as_array();
    let scheme = schemes
        .and_then(|schemes| {
            schemes
                .iter()
                .filter_map(Value::as_str)
                .find(|scheme| matches!(*scheme, "http" | "https"))
        })
        .unwrap_or("https");
    let host = spec["host"].as_str()?;
    let path = spec["basePath"].as_str().unwrap_or("");
    let url = format!("{scheme}://{host}{path}");
    valid_base(&url).then_some(url)
}

fn valid_base(base: &str) -> bool {
    !base.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        && url::Url::parse(base).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
}

fn compile_operation(
    spec: &Value,
    path: &str,
    method: &str,
    path_item: &Map<String, Value>,
    operation: &Value,
) -> Operation {
    let label = operation["summary"]
        .as_str()
        .or_else(|| operation["operationId"].as_str())
        .unwrap_or(method);
    let label = label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(180)
        .collect();
    let mut parameters = BTreeMap::new();
    for params in [path_item.get("parameters"), operation.get("parameters")] {
        for parameter in params
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(256)
        {
            if let Some(parameter) = resolved(spec, parameter)
                && let (Some(kind), Some(name)) =
                    (parameter["in"].as_str(), parameter["name"].as_str())
            {
                parameters.insert((kind, name), parameter);
            }
        }
    }
    let mut query = Vec::new();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut path = path.to_owned();
    let mut body = json_body(spec, &operation["requestBody"]);
    for ((kind, name), parameter) in parameters {
        let example = [
            &parameter["example"],
            &parameter["schema"]["example"],
            &parameter["schema"]["default"],
            &parameter["default"],
        ]
        .into_iter()
        .find_map(|value| match value {
            Value::String(value) => Some(value.clone()),
            Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
            _ => None,
        });
        let optional = parameter["required"].as_bool() != Some(true);
        match kind {
            "path" => {
                let value = example
                    .as_deref()
                    .map(encode)
                    .unwrap_or_else(|| variable(name));
                path = path.replace(&format!("{{{name}}}"), &value);
            }
            "query" if !optional || example.is_some() => {
                query.push((
                    encode(name),
                    example
                        .as_deref()
                        .map(encode)
                        .unwrap_or_else(|| variable(name)),
                ));
            }
            "header" if !optional && header_name(name) => {
                headers.push((name.into(), variable(name)));
            }
            "body" if body.is_none() => {
                body = sample(spec, &parameter["schema"], 0);
            }
            _ => (),
        }
    }
    if body.is_some()
        && !headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("content-type"))
    {
        headers.push(("Content-Type".into(), "application/json".into()));
    }
    Operation {
        label,
        method: method.to_uppercase(),
        path,
        query,
        headers,
        body,
    }
}

fn variable(name: &str) -> String {
    let name = name
        .chars()
        .take(80)
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect::<String>();
    format!("{{{{{name}}}}}")
}

fn header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn encode(text: &str) -> String {
    let mut rendered = String::new();
    for byte in text.bytes().take(512) {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            rendered.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(rendered, "%{byte:02X}");
        }
    }
    rendered
}

fn json_body(spec: &Value, body: &Value) -> Option<Value> {
    let body = resolved(spec, body)?;
    let representation = body["content"]
        .as_object()?
        .iter()
        .find(|(kind, _)| *kind == "application/json" || kind.ends_with("+json"))?
        .1;
    representation
        .get("example")
        .cloned()
        .or_else(|| {
            representation["examples"]
                .as_object()?
                .values()
                .find_map(|value| resolved(spec, value)?.get("value").cloned())
        })
        .or_else(|| sample(spec, &representation["schema"], 0))
}

fn sample(spec: &Value, schema: &Value, depth: usize) -> Option<Value> {
    if depth >= 3 || !schema.is_object() {
        return None;
    }
    let schema = resolved(spec, schema)?;
    if let Some(value) = ["example", "default"]
        .iter()
        .find_map(|key| schema.get(key))
    {
        return Some(value.clone());
    }
    if let Some(value) = schema["enum"].as_array().and_then(|values| values.first()) {
        return Some(value.clone());
    }
    let kind = schema["type"].as_str();
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        return Some(Value::Object(
            properties
                .iter()
                .take(16)
                .filter_map(|(name, property)| {
                    if property["readOnly"].as_bool() == Some(true) {
                        return None;
                    }
                    sample(spec, property, depth + 1).map(|value| (name.clone(), value))
                })
                .collect(),
        ));
    }
    match kind? {
        "object" => Some(Value::Object(Map::new())),
        "array" => Some(Value::Array(
            sample(spec, &schema["items"], depth + 1)
                .into_iter()
                .collect(),
        )),
        "number" | "integer" => Some(0.into()),
        "boolean" => Some(false.into()),
        "string" => Some("example".into()),
        _ => None,
    }
}

fn render(api: &Api, base: &str, selected: &BTreeSet<usize>) -> io::Result<String> {
    if !valid_base(base) {
        return Err(io::Error::other(
            "Enter an absolute HTTP or HTTPS base URL without credentials, query, or fragment.",
        ));
    }
    let mut text = String::new();
    for operation in selected
        .iter()
        .filter_map(|&index| api.operations.get(index))
    {
        use std::fmt::Write as _;
        let path = path_variables(&operation.path);
        let _ = write!(
            text,
            "### {}\n{} {}{}",
            operation.label,
            operation.method,
            base.trim_end_matches('/'),
            path
        );
        for (index, (name, value)) in operation.query.iter().enumerate() {
            let _ = write!(text, "{}{name}={value}", if index == 0 { '?' } else { '&' });
        }
        text.push('\n');
        for (name, value) in &operation.headers {
            let _ = writeln!(text, "{name}: {value}");
        }
        if let Some(body) = &operation.body {
            text.push('\n');
            text.push_str(&serde_json::to_string_pretty(body).map_err(io::Error::other)?);
            text.push('\n');
        }
        text.push('\n');
        if text.len() > LIMIT {
            return Err(io::Error::other(
                "The generated requests exceed 2 MiB. Select fewer operations.",
            ));
        }
    }
    Ok(text)
}

fn path_variables(path: &str) -> String {
    static VARIABLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\{\{[A-Za-z0-9_]+\}\}|\{([^{}]+)\}")
            .expect("static OpenAPI path variables")
    });
    VARIABLE
        .replace_all(path, |capture: &regex::Captures<'_>| {
            capture
                .get(1)
                .map_or_else(|| capture[0].to_owned(), |value| variable(value.as_str()))
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn imports_openapi_operations_with_local_refs_variables_and_json_body() -> io::Result<()> {
        let spec = json!({
            "openapi":"3.1.0", "servers":[{"url":"https://{region}.example.com/v1","variables":{"region":{"default":"eu"}}}],
            "components":{"parameters":{"Pet":{"in":"path","name":"pet-id","required":true}}},
            "paths":{"/pets/{pet-id}":{"parameters":[{"$ref":"#/components/parameters/Pet"}],
                "post":{"summary":"Create pet","parameters":[{"in":"query","name":"mode","required":true,"example":"two words"}],
                    "requestBody":{"content":{"application/json":{"schema":{"type":"object","properties":{"name":{"type":"string"}}}}}}}}}
        });
        let api = api(&spec)?;
        let text = render(&api, &api.base, &BTreeSet::from([0]))?;
        assert!(text.contains("POST https://eu.example.com/v1/pets/{{pet_id}}?mode=two%20words"));
        assert!(text.contains("Content-Type: application/json\n\n{\n  \"name\": \"example\""));
        assert!(render(&api, "https://user:token@example.com", &BTreeSet::from([0])).is_err());
        Ok(())
    }

    #[test]
    fn imports_swagger_v2_host_and_base_path() -> io::Result<()> {
        let api = api(
            &json!({"swagger":"2.0", "host":"example.com","basePath":"/v2","paths":{"/pets":{"get":{}}}}),
        )?;
        assert_eq!(api.base, "https://example.com/v2");
        assert!(
            render(&api, &api.base, &BTreeSet::from([0]))?
                .contains("GET https://example.com/v2/pets")
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires Ruby with its YAML library"]
    fn reads_openapi_yaml_without_running_requests() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let api = parse(
            "openapi: 3.0.3\nservers:\n  - url: https://example.com\npaths:\n  /pets:\n    get:\n      summary: List pets\n",
            directory.path(),
        )?;
        assert_eq!(api.operations[0].label, "List pets");
        Ok(())
    }
}
