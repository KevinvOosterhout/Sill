use super::{job, node_tool, oxlint, read_report, source_input};
use crate::{
    editor::Editor,
    runner::{RunConfig, Runner, TaskState},
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    thread,
    time::{Duration, Instant},
};

const FORMAT_LIMIT: usize = 6 * 1024 * 1024;
const OUTPUT_LIMIT: usize = 64 * 1024;
const MAX_PENDING: usize = 96;
const TOOL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Style {
    Eslint,
    Prettier,
    Oxlint,
    Oxfmt,
    Rustfmt,
    Ruff,
    Black,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub reformat: Vec<Style>,
    pub fix_on_save: bool,
    pub prettier_on_save: bool,
    pub oxlint_on_save: bool,
    pub oxfmt_on_save: bool,
    pub rustfmt_on_save: bool,
    pub ruff_on_save: bool,
    pub black_on_save: bool,
    pub ty_on_save: bool,
}

impl Preferences {
    pub(super) fn on_save(&mut self, style: Style) -> &mut bool {
        match style {
            Style::Eslint => &mut self.fix_on_save,
            Style::Prettier => &mut self.prettier_on_save,
            Style::Oxlint => &mut self.oxlint_on_save,
            Style::Oxfmt => &mut self.oxfmt_on_save,
            Style::Rustfmt => &mut self.rustfmt_on_save,
            Style::Ruff => &mut self.ruff_on_save,
            Style::Black => &mut self.black_on_save,
        }
    }

    pub(super) fn styles(&self, path: &Path, save: bool) -> Vec<Style> {
        Style::ALL
            .into_iter()
            .filter(|&style| {
                style.supports(path)
                    && if save {
                        match style {
                            Style::Eslint => self.fix_on_save,
                            Style::Prettier => self.prettier_on_save,
                            Style::Oxlint => self.oxlint_on_save,
                            Style::Oxfmt => self.oxfmt_on_save,
                            Style::Rustfmt => self.rustfmt_on_save,
                            Style::Ruff => self.ruff_on_save,
                            Style::Black => self.black_on_save,
                        }
                    } else {
                        self.reformat.contains(&style)
                    }
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Formatter {
    active: Option<Active>,
    queued: VecDeque<Request>,
    pub status: Option<String>,
    pub check_output: String,
}

pub(super) struct Request {
    pub path: PathBuf,
    pub revision: u64,
    pub styles: Vec<Style>,
    pub save: bool,
    pub check: bool,
}

struct Active {
    request: Request,
    result: Receiver<Result<Outcome, String>>,
    _cancel: Sender<()>,
}

enum Outcome {
    Format(String),
    Check { output: String, succeeded: bool },
}

impl Style {
    pub(super) const ALL: [Self; 7] = [
        Self::Eslint,
        Self::Oxlint,
        Self::Prettier,
        Self::Oxfmt,
        Self::Rustfmt,
        Self::Ruff,
        Self::Black,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Eslint => "ESLint --fix",
            Self::Prettier => "Prettier",
            Self::Oxlint => "Oxlint --fix",
            Self::Oxfmt => "Oxfmt",
            Self::Rustfmt => "Rustfmt",
            Self::Ruff => "Ruff",
            Self::Black => "Black",
        }
    }

    pub(super) fn file_types(self) -> &'static str {
        match self {
            Self::Eslint | Self::Oxlint => "JavaScript, TypeScript, Vue, Svelte, Astro",
            Self::Prettier => "Web, JSON, Markdown, YAML, GraphQL",
            Self::Oxfmt => "Web, JSON, Markdown, YAML, GraphQL, TOML",
            Self::Rustfmt => "Rust",
            Self::Ruff | Self::Black => "Python",
        }
    }

    pub(super) fn supports(self, path: &Path) -> bool {
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        match self {
            Self::Rustfmt => extension == "rs",
            Self::Ruff | Self::Black => python_file(path),
            Self::Eslint | Self::Oxlint | Self::Prettier | Self::Oxfmt => {
                matches!(
                    extension,
                    "js" | "jsx"
                        | "mjs"
                        | "cjs"
                        | "ts"
                        | "tsx"
                        | "mts"
                        | "cts"
                        | "vue"
                        | "svelte"
                        | "astro"
                ) || matches!(self, Self::Prettier | Self::Oxfmt)
                    && matches!(
                        extension,
                        "json"
                            | "jsonc"
                            | "css"
                            | "scss"
                            | "less"
                            | "html"
                            | "md"
                            | "mdx"
                            | "yaml"
                            | "yml"
                            | "graphql"
                            | "gql"
                    )
                    || self == Self::Oxfmt
                        && (matches!(
                            extension,
                            "toml"
                                | "json5"
                                | "htm"
                                | "xhtml"
                                | "markdown"
                                | "graphqls"
                                | "pcss"
                                | "postcss"
                                | "hbs"
                                | "handlebars"
                                | "mjml"
                        ) || matches!(
                            path.file_name().and_then(|name| name.to_str()),
                            Some(".babelrc" | ".swcrc")
                        ))
            }
        }
    }

    fn command(
        self,
        root: &Path,
        path: &Path,
        interpreter: Option<&Path>,
    ) -> io::Result<RunConfig> {
        let folder = path.parent().unwrap_or(root);
        let mut config = match self {
            Self::Rustfmt => {
                let mut config = job(
                    self.name(),
                    "rustfmt",
                    &["--emit", "stdout", "--config", "skip_children=true"],
                );
                if let Some(edition) = rust_edition(root, folder)? {
                    config.args.extend(["--edition".into(), edition]);
                }
                config.cwd = folder.into();
                return Ok(config);
            }
            Self::Eslint | Self::Oxlint | Self::Prettier | Self::Oxfmt => {
                let (program, args): (&str, &[&str]) = match self {
                    Self::Eslint => (
                        "eslint",
                        &[
                            "--fix-dry-run",
                            "--stdin",
                            "--format",
                            "json",
                            "--stdin-filename",
                        ],
                    ),
                    Self::Prettier => ("prettier", &["--stdin-filepath"]),
                    Self::Oxlint => ("oxlint", &["--lsp"]),
                    Self::Oxfmt => ("oxfmt", &["--stdin-filepath"]),
                    _ => unreachable!("Node file tool"),
                };
                let mut config = job(self.name(), &node_tool(root, folder, program), args);
                config.cwd = if matches!(self, Self::Eslint | Self::Prettier) {
                    folder
                        .ancestors()
                        .take_while(|directory| directory.starts_with(root))
                        .find(|directory| directory.join("package.json").is_file())
                        .unwrap_or(root)
                        .into()
                } else {
                    root.into()
                };
                #[cfg(target_os = "macos")]
                if let Some(path) = crate::lsp::languages::macos_node_fallback_path()
                    .and_then(std::ffi::OsStr::to_str)
                {
                    config.env.insert("PATH".into(), path.into());
                }
                config
            }
            Self::Ruff => job(
                self.name(),
                &python_tool(interpreter, "ruff"),
                &["format", "--force-exclude", "--stdin-filename"],
            ),
            Self::Black => job(
                self.name(),
                &python_tool(interpreter, "black"),
                &["--quiet", "--stdin-filename"],
            ),
        };
        if self != Self::Oxlint {
            config.args.push(path.to_string_lossy().into_owned());
        }
        if matches!(self, Self::Ruff | Self::Black) {
            config.args.push("-".into());
            config.cwd = folder.into();
        }
        Ok(config)
    }

    fn output(self, stdout: String, input: String) -> Result<String, String> {
        if self != Self::Eslint {
            // Some formatter builds can skip stdin files without emitting their text.
            if matches!(self, Self::Black | Self::Oxfmt)
                && stdout.is_empty()
                && !input.trim().is_empty()
            {
                return Ok(input);
            }
            return Ok(stdout);
        }
        let report: serde_json::Value =
            serde_json::from_str(&stdout).map_err(|error| error.to_string())?;
        let file = report.get(0).ok_or("ESLint did not return this file.")?;
        if let Some(fatal) = file["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|msg| msg["fatal"] == true)
        {
            return Err(fatal["message"]
                .as_str()
                .unwrap_or("ESLint could not parse the file.")
                .into());
        }
        Ok(file["output"].as_str().map_or(input, str::to_owned))
    }
}

pub(super) fn python_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("py" | "pyi")
    )
}

fn python_tool(interpreter: Option<&Path>, program: &str) -> String {
    let binary = interpreter.and_then(Path::parent).map(|bin| {
        if cfg!(windows) {
            bin.join(format!("{program}.exe"))
        } else {
            bin.join(program)
        }
    });
    binary.filter(|path| path.is_file()).map_or_else(
        || program.into(),
        |path| path.to_string_lossy().into_owned(),
    )
}

fn cargo_manifest(directory: &Path) -> io::Result<Option<toml::Value>> {
    let file = match File::open(directory.join("Cargo.toml")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut text = String::new();
    file.take(1024 * 1024 + 1).read_to_string(&mut text)?;
    if text.len() > 1024 * 1024 {
        return Err(io::Error::other(
            "Cargo.toml exceeds the formatting size limit.",
        ));
    }
    text.parse().map(Some).map_err(io::Error::other)
}

fn rust_edition(root: &Path, folder: &Path) -> io::Result<Option<String>> {
    let mut inherited = false;
    for directory in folder.ancestors() {
        if !inherited && !directory.starts_with(root) {
            break;
        }
        let Some(manifest) = cargo_manifest(directory)? else {
            continue;
        };
        if !inherited && let Some(package) = manifest.get("package") {
            match package.get("edition") {
                Some(edition)
                    if edition.get("workspace").and_then(toml::Value::as_bool) == Some(true) =>
                {
                    // A member can explicitly point to a workspace outside its ancestry.
                    if let Some(workspace) = package.get("workspace").and_then(toml::Value::as_str)
                    {
                        let workspace = cargo_manifest(&directory.join(workspace))?;
                        return Ok(workspace.as_ref().and_then(workspace_edition));
                    }
                    inherited = true;
                }
                edition => return Ok(edition.and_then(toml::Value::as_str).map(str::to_owned)),
            }
        }
        if inherited && manifest.get("workspace").is_some() {
            return Ok(workspace_edition(&manifest));
        }
    }
    Ok(None)
}

fn workspace_edition(manifest: &toml::Value) -> Option<String> {
    Some(
        manifest
            .get("workspace")?
            .get("package")?
            .get("edition")?
            .as_str()?
            .to_owned(),
    )
}

impl Formatter {
    pub(super) fn running(&self) -> bool {
        self.active.is_some() || !self.queued.is_empty()
    }

    pub(super) fn saving(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.request.save)
            || self.queued.iter().any(|request| request.save)
    }

    pub(super) fn cancel(&mut self) {
        self.queued.clear();
        self.active = None;
        self.status = Some("File tools stopped.".into());
    }

    pub(super) fn queue(&mut self, request: Request) -> bool {
        if !self.running() {
            self.check_output.clear();
        }
        self.queued.retain(|pending| pending.path != request.path);
        if self.queued.len() >= MAX_PENDING {
            return false;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.request.path == request.path)
        {
            self.active = None;
        }
        self.queued.push_back(request);
        true
    }

    pub(super) fn poll(
        &mut self,
        root: &Path,
        python: Option<&Path>,
        editor: &mut Editor,
        ctx: &egui::Context,
    ) -> Option<String> {
        if editor.autosaving() {
            return None;
        }
        let mut error = None;
        if let Some(active) = &self.active {
            let result = if !current(&active.request, editor) {
                Some(Err(
                    "The editor version changed. Run the action again.".into()
                ))
            } else {
                match active.result.try_recv() {
                    Ok(result) => Some(result),
                    Err(TryRecvError::Disconnected) => {
                        Some(Err("The file tool stopped unexpectedly.".into()))
                    }
                    Err(TryRecvError::Empty) => None,
                }
            };
            if let Some(result) = result {
                let request = self.active.take().expect("active request").request;
                error = self.finish(editor, request, result, ctx);
            }
        }
        while !editor.autosaving()
            && self.active.is_none()
            && let Some(request) = self.queued.pop_front()
        {
            let Some(document) = editor
                .documents()
                .iter()
                .find(|doc| doc.path == request.path && doc.revision == request.revision)
            else {
                self.status = Some(format!(
                    "Skipped {} because the editor version changed.",
                    request.path.display()
                ));
                continue;
            };
            let input = (!request.styles.is_empty()).then(|| document.text.clone());
            let work = start(root, python, ctx, request, input);
            match work {
                Ok(active) => {
                    self.status = Some(format!(
                        "Running file tools for {}…",
                        active.request.path.display()
                    ));
                    self.active = Some(active);
                }
                Err(failure) => {
                    let message = format!("Couldn’t start file tools. {failure}");
                    self.status = Some(message.clone());
                    error = Some(message);
                }
            }
        }
        if self.running() {
            ctx.request_repaint_after(Duration::from_millis(45));
        }
        error
    }

    fn finish(
        &mut self,
        editor: &mut Editor,
        request: Request,
        result: Result<Outcome, String>,
        ctx: &egui::Context,
    ) -> Option<String> {
        let path = request.path.clone();
        let result = result.and_then(|outcome| match outcome {
            Outcome::Check { output, succeeded } => {
                self.append_output(&output);
                self.status = Some(format!(
                    "ty {} for {}.",
                    if succeeded {
                        "passed"
                    } else {
                        "reported problems"
                    },
                    request.path.display()
                ));
                Ok((!succeeded).then(|| {
                    format!(
                        "ty found problems in {}. See File Tool Output.",
                        path.display()
                    )
                }))
            }
            Outcome::Format(output) => {
                let changed = editor
                    .stage_formatted_text(&request.path, request.revision, output)
                    .map_err(|error| error.to_string())?;
                if changed && request.save {
                    editor
                        .start_save(ctx, std::slice::from_ref(&request.path), false)
                        .map_err(|error| error.to_string())?;
                }
                self.status = Some(
                    match (changed, request.save) {
                        (false, _) => "File already matches the formatter output.",
                        (true, true) => "Formatting applied.",
                        (true, false) => "Formatting applied. Review and save the editor changes.",
                    }
                    .into(),
                );
                if request.check
                    && let Some(document) = editor
                        .documents()
                        .iter()
                        .find(|doc| doc.path == request.path)
                {
                    self.queued.push_front(Request {
                        path: request.path,
                        revision: document.revision,
                        styles: Vec::new(),
                        save: false,
                        check: true,
                    });
                }
                Ok(None)
            }
        });
        match result {
            Ok(notice) => notice,
            Err(error) => {
                let message = format!("Couldn’t process {}. {error}", path.display());
                self.append_output(&message);
                self.status = Some(message.clone());
                Some(message)
            }
        }
    }

    fn append_output(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.check_output.push_str(text);
        self.check_output.push('\n');
        let mut start = self.check_output.len().saturating_sub(OUTPUT_LIMIT);
        while !self.check_output.is_char_boundary(start) {
            start += 1;
        }
        self.check_output.drain(..start);
    }
}

fn current(request: &Request, editor: &Editor) -> bool {
    editor
        .documents()
        .iter()
        .any(|doc| doc.path == request.path && doc.revision == request.revision)
}

fn start(
    root: &Path,
    python: Option<&Path>,
    ctx: &egui::Context,
    request: Request,
    input: Option<String>,
) -> io::Result<Active> {
    let (result, receive) = mpsc::channel();
    let (cancel, cancelled) = mpsc::channel();
    let root = root.to_path_buf();
    let python = python.map(Path::to_path_buf);
    let path = request.path.clone();
    let styles = request.styles.clone();
    let viewport = ctx.viewport_id();
    let ctx = ctx.clone();
    thread::Builder::new()
        .name("file-tools".into())
        .spawn(move || {
            let python = python.or_else(|| crate::python::local_interpreter(&root));
            let result_value = run_tools(
                &root,
                &path,
                python.as_deref(),
                &styles,
                input,
                &cancelled,
                &ctx,
            );
            let _ = result.send(result_value);
            ctx.request_repaint_of(viewport);
        })?;
    Ok(Active {
        request,
        result: receive,
        _cancel: cancel,
    })
}

fn run_tools(
    root: &Path,
    path: &Path,
    python: Option<&Path>,
    styles: &[Style],
    input: Option<String>,
    cancelled: &Receiver<()>,
    ctx: &egui::Context,
) -> Result<Outcome, String> {
    let mut runner = Runner::default();
    if let Some(mut input) = input {
        for &style in styles {
            let run = || -> Result<String, String> {
                let config = style
                    .command(root, path, python)
                    .map_err(|error| error.to_string())?;
                if style == Style::Oxlint {
                    return oxlint::fix(&config, path, input, cancelled, ctx).map_err(|error| {
                        format!("Check the Oxlint installation and project configuration. {error}")
                    });
                }
                let report = tempfile::tempdir().map_err(|error| error.to_string())?;
                runner
                    .start_filter(
                        root,
                        &config,
                        source_input(&input).map_err(|error| error.to_string())?,
                        &report.path().join("stdout"),
                        FORMAT_LIMIT as u64 + 1,
                    )
                    .map_err(start_error)?;
                wait_for_tool(&mut runner, cancelled)?;
                if runner.state() != TaskState::Succeeded
                    && (style != Style::Eslint || runner.exit_code() != Some(1))
                {
                    return Err(tool_error(&runner));
                }
                let stdout = read_report(&report, FORMAT_LIMIT)?;
                style.output(stdout, input)
            };
            input = run().map_err(|error| format!("{} · {error}", style.name()))?;
        }
        return Ok(Outcome::Format(input));
    }
    let mut config = job(
        "ty",
        &python_tool(python, "ty"),
        &["check", "--force-exclude", "--output-format", "concise"],
    );
    if let Some(interpreter) = python {
        config.args.extend([
            "--python".into(),
            interpreter.to_string_lossy().into_owned(),
        ]);
    }
    config.args.push(path.to_string_lossy().into_owned());
    runner.start(root, &config).map_err(start_error)?;
    wait_for_tool(&mut runner, cancelled)?;
    let succeeded = runner.state() == TaskState::Succeeded;
    let output = runner.output().trim().to_owned();
    if !succeeded && runner.exit_code() != Some(1) {
        return Err(tool_error(&runner));
    }
    Ok(Outcome::Check { output, succeeded })
}

fn wait_for_tool(runner: &mut Runner, cancelled: &Receiver<()>) -> Result<(), String> {
    let started = Instant::now();
    loop {
        runner.poll();
        if !runner.is_running() {
            return Ok(());
        }
        if started.elapsed() >= TOOL_TIMEOUT {
            return Err("The tool timed out. Check its configuration and retry.".into());
        }
        if cancelled.recv_timeout(Duration::from_millis(20)) != Err(RecvTimeoutError::Timeout) {
            return Err("The tool was stopped.".into());
        }
    }
}

fn start_error(error: io::Error) -> String {
    format!("Couldn’t start the tool. Check its installation and retry. {error}")
}

fn tool_error(runner: &Runner) -> String {
    let output = runner.output().trim();
    if output.is_empty() {
        runner.status().into()
    } else {
        output.chars().take(2000).collect()
    }
}
