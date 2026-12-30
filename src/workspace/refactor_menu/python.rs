use std::{
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::json;

use super::{Inputs, Plan, ProjectTools, Source};

mod files;
pub(super) mod move_symbol;
pub(super) use files::Files;
use files::{Move, NotebookExport};

const TRANSFORM: &str = include_str!("python/transform.py");
const EXPORT: &str = include_str!("python/export.py");
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    IntroduceAttribute,
    ExtractFunction,
    ToPythonFile,
    ExportNotebook(NotebookFormat),
    ToNotebook,
    ToPackage,
    ToModule,
    GenerateTest,
    MoveSymbol,
    RuffFixes,
    RuffOpen,
}

#[derive(Clone, Copy)]
pub(in crate::workspace) enum NotebookFormat {
    Markdown,
    Pdf,
    Html,
    AsciiDoc,
    CustomTemplate,
    Latex,
    QtPdf,
    QtPng,
    Rst,
    Script,
    Slides,
    WebPdf,
}

impl NotebookFormat {
    fn exporter(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Pdf => "pdf",
            Self::Html | Self::CustomTemplate => "html",
            Self::AsciiDoc => "asciidoc",
            Self::Latex => "latex",
            Self::QtPdf => "qtpdf",
            Self::QtPng => "qtpng",
            Self::Rst => "rst",
            Self::Script => "script",
            Self::Slides => "slides",
            Self::WebPdf => "webpdf",
        }
    }

    fn requires(self) -> &'static str {
        match self {
            Self::AsciiDoc | Self::Latex | Self::Rst => {
                "Install nbconvert and Pandoc in the project toolchain."
            }
            Self::Pdf => "Install nbconvert, Pandoc, and a LaTeX distribution with XeLaTeX.",
            Self::QtPdf | Self::QtPng => {
                "Install nbconvert with its Qt export dependencies in the project interpreter."
            }
            Self::WebPdf => {
                "Install nbconvert with webpdf support and install its Playwright Chromium browser."
            }
            _ => "Install nbconvert in the project interpreter.",
        }
    }
}

pub(super) struct PythonPlan {
    pub(super) plan: Plan,
    pub(super) special: Option<Files>,
}

pub(super) fn available_path(action: Action, path: &Path, selected: bool) -> bool {
    let extension = path.extension().and_then(|ext| ext.to_str());
    match action {
        Action::ToPythonFile | Action::ExportNotebook(_) => extension == Some("ipynb"),
        Action::ToPackage => {
            extension == Some("py") && path.file_stem().is_some_and(|name| name != "__init__")
        }
        Action::ToModule => path.file_name().is_some_and(|name| name == "__init__.py"),
        Action::IntroduceAttribute | Action::ExtractFunction => extension == Some("py") && selected,
        Action::ToNotebook | Action::GenerateTest | Action::MoveSymbol => extension == Some("py"),
        Action::RuffOpen | Action::RuffFixes => matches!(extension, Some("py" | "pyi")),
    }
}

pub(super) fn plan(
    action: Action,
    source: &Source,
    inputs: &Inputs,
    context: &ProjectTools<'_>,
    cancel: &AtomicBool,
) -> Result<PythonPlan, String> {
    if !available_path(action, &source.path, !source.selection.is_empty()) {
        return Err(
            "Open matching Python source or a notebook and select source where required.".into(),
        );
    }
    let interpreter = python_command(context, &source.root);
    let unchanged = || Plan {
        text: source.text.clone(),
        creates: Vec::new(),
    };
    let mut special = None;
    let plan = match action {
        Action::RuffOpen | Action::RuffFixes => edit(apply_ruff(source, &interpreter, cancel)?),
        Action::IntroduceAttribute | Action::ExtractFunction => {
            let mode = if matches!(action, Action::IntroduceAttribute) {
                "attribute"
            } else {
                "extract"
            };
            edit(transform(source, inputs, mode, &interpreter, cancel)?)
        }
        Action::ToPythonFile => create(
            source,
            target(source, &inputs.name, "py", None)?,
            transform(source, inputs, "to_python", &interpreter, cancel)?,
        ),
        Action::ToNotebook => create(
            source,
            target(source, &inputs.name, "ipynb", None)?,
            transform(source, inputs, "to_notebook", &interpreter, cancel)?,
        ),
        Action::GenerateTest => create(
            source,
            target(source, &inputs.name, "py", Some("test_"))?,
            transform(source, inputs, "test", &interpreter, cancel)?,
        ),
        Action::ToPackage | Action::ToModule => {
            let is_package = matches!(action, Action::ToPackage);
            let mode = if is_package {
                "to_package"
            } else {
                "to_module"
            };
            let text = transform(source, inputs, mode, &interpreter, cancel)?;
            special = Some(Files::Move(Move::prepare(source, is_package, &text)?));
            unchanged()
        }
        Action::MoveSymbol => return Err("The move requires a project snapshot.".into()),
        Action::ExportNotebook(format) => {
            special = Some(Files::Export(export(
                source,
                inputs,
                format,
                &interpreter,
                cancel,
            )?));
            unchanged()
        }
    };
    Ok(PythonPlan { plan, special })
}

fn edit(text: String) -> Plan {
    Plan {
        text,
        creates: Vec::new(),
    }
}

fn create(source: &Source, path: PathBuf, text: String) -> Plan {
    Plan {
        text: source.text.clone(),
        creates: vec![(path, text)],
    }
}

fn target(
    source: &Source,
    requested: &str,
    extension: &str,
    prefix: Option<&str>,
) -> Result<PathBuf, String> {
    let name = requested.trim();
    let name = if name.is_empty() {
        let stem = source
            .path
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("The source filename must be UTF-8.")?;
        format!("{}{stem}.{extension}", prefix.unwrap_or_default())
    } else {
        checked_name(name)?;
        if name.ends_with(&format!(".{extension}")) {
            name.to_owned()
        } else {
            format!("{name}.{extension}")
        }
    };
    let path = source.path.with_file_name(name);
    if path == source.path {
        return Err("Choose a different output filename.".into());
    }
    Ok(path)
}

fn checked_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 140
        || name.starts_with('.')
        || name.ends_with(['.', ' '])
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '?' | '"' | '*' | '<' | '>' | '|')
        })
    {
        return Err("Enter a plain filename beside the source file.".into());
    }
    Ok(())
}

fn python_command(context: &ProjectTools<'_>, root: &Path) -> PathBuf {
    context
        .python
        .map(Path::to_owned)
        .or_else(|| crate::python::local_interpreter(root))
        .unwrap_or_else(|| PathBuf::from(crate::python::SYSTEM_PYTHON))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply {
    Success { text: String },
    Error { error: String },
}

fn transform(
    source: &Source,
    inputs: &Inputs,
    mode: &str,
    interpreter: &Path,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let request = json!({
        "action": mode,
        "source": source.text,
        "start": source.selection.start,
        "end": source.selection.end,
        "name": inputs.name.trim(),
        "details": inputs.details.trim(),
        "path": source.path,
        "root": source.root,
    });
    let mut command = Command::new(interpreter);
    command.args(["-I", "-c", TRANSFORM]);
    let response = run(
        command,
        &source.root,
        request.to_string().as_bytes(),
        Duration::from_secs(8),
        cancel,
    )
    .map_err(|error| format!("Couldn’t run the project Python interpreter. {error}"))?;
    match serde_json::from_slice::<Reply>(&response) {
        Ok(Reply::Success { text }) => Ok(text),
        Ok(Reply::Error { error }) => Err(error),
        Err(_) => Err("Python returned an invalid refactoring response.".into()),
    }
}

fn apply_ruff(source: &Source, interpreter: &Path, cancel: &AtomicBool) -> Result<String, String> {
    let arguments = [
        "check",
        "--fix-only",
        "--no-unsafe-fixes",
        "--no-cache",
        "--stdin-filename",
    ];
    let configure = |command: &mut Command| {
        command.args(arguments).arg(&source.path).arg("-");
    };
    let run_ruff = |command| {
        run(
            command,
            &source.root,
            source.text.as_bytes(),
            Duration::from_secs(20),
            cancel,
        )
    };
    let mut in_env = Command::new(interpreter);
    in_env.args(["-I", "-m", "ruff"]);
    configure(&mut in_env);
    let response = match run_ruff(in_env) {
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.to_string().contains("No module named ruff") =>
        {
            let mut standalone = Command::new("ruff");
            configure(&mut standalone);
            run_ruff(standalone)
        }
        result => result,
    }
    .map_err(|error| {
        format!(
            "Couldn’t apply Ruff fixes. Install Ruff in the project environment or on PATH. {error}"
        )
    })?;
    String::from_utf8(response).map_err(|_| "Ruff returned non-UTF-8 source.".into())
}

fn export(
    source: &Source,
    inputs: &Inputs,
    format: NotebookFormat,
    interpreter: &Path,
    cancel: &AtomicBool,
) -> Result<NotebookExport, String> {
    let stem = if inputs.name.trim().is_empty() {
        source
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or("The notebook filename must be UTF-8.")?
    } else {
        inputs.name.trim()
    };
    checked_name(stem)?;
    let (exporter, template) = if matches!(format, NotebookFormat::CustomTemplate) {
        let details = inputs.details.trim();
        let (template, exporter) = details.split_once(':').unwrap_or((details, "html"));
        if template.is_empty()
            || template.len() > 80
            || !template
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(
                "Enter an installed nbconvert template name, such as lab or classic.".into(),
            );
        }
        if !matches!(
            exporter,
            "html" | "markdown" | "asciidoc" | "latex" | "rst" | "python" | "slides"
        ) {
            return Err("Choose a template output format of html, markdown, asciidoc, latex, rst, python, or slides.".into());
        }
        (exporter, Some(template))
    } else {
        (format.exporter(), None)
    };
    let temp = tempfile::tempdir().map_err(|error| error.to_string())?;
    let staging = temp
        .path()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let request = json!({
        "source": source.text,
        "exporter": exporter,
        "name": stem,
        "template": template,
        "output": staging,
    });
    let mut command = Command::new(interpreter);
    command.args(["-I", "-c", EXPORT]);
    let result = run(
        command,
        &source.root,
        request.to_string().as_bytes(),
        Duration::from_secs(90),
        cancel,
    )
    .map_err(|error| {
        format!(
            "Couldn’t export the notebook. {} {error}",
            format.requires()
        )
    })?;
    let manifest: Vec<String> = serde_json::from_slice(&result)
        .map_err(|_| "nbconvert returned an invalid output manifest.")?;
    NotebookExport::prepare(
        source,
        &staging,
        &manifest,
        matches!(format, NotebookFormat::Script),
    )
}

fn run(
    mut command: Command,
    working_dir: &Path,
    data: &[u8],
    timeout: Duration,
    cancelled: &AtomicBool,
) -> io::Result<Vec<u8>> {
    let cancel_error =
        || io::Error::new(io::ErrorKind::Interrupted, "The refactoring was cancelled.");
    if cancelled.load(Ordering::Relaxed) {
        return Err(cancel_error());
    }
    let mut input = tempfile::tempfile()?;
    input.write_all(data)?;
    input.rewind()?;
    let mut response = tempfile::tempfile()?;
    let mut diagnostics = tempfile::tempfile()?;
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .current_dir(working_dir)
        .stdin(input)
        .stdout(Stdio::from(response.try_clone()?))
        .stderr(Stdio::from(diagnostics.try_clone()?))
        .spawn()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        if cancelled.load(Ordering::Relaxed) {
            break Err(cancel_error());
        }
        if Instant::now() >= deadline {
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The tool timed out.",
            ));
        }
        if response
            .metadata()
            .is_ok_and(|metadata| metadata.len() > MAX_OUTPUT)
            || diagnostics
                .metadata()
                .is_ok_and(|metadata| metadata.len() > MAX_OUTPUT)
        {
            break Err(io::Error::other("The tool exceeded its output limit."));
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
        let mut message = Vec::new();
        diagnostics.take(4096).read_to_end(&mut message)?;
        let message = String::from_utf8_lossy(&message);
        return Err(io::Error::other(if message.trim().is_empty() {
            format!("The tool exited with {status}.")
        } else {
            message.trim().to_owned()
        }));
    }
    response.rewind()?;
    let mut result = Vec::new();
    response.take(MAX_OUTPUT + 1).read_to_end(&mut result)?;
    if result.len() as u64 > MAX_OUTPUT {
        return Err(io::Error::other("The tool exceeded its output limit."));
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
