use super::transport::Endpoint;
use crate::runner::{RunConfig, RunKind};
use serde_json::{Value, json};
use std::io::BufRead;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(super) struct Launch {
    pub endpoint: Endpoint,
    pub adapter_id: &'static str,
    pub request: Request,
    pub terminate_debuggee: bool,
    pub arguments: Value,
    pub label: String,
    pub help: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Request {
    Launch,
    Attach,
}

impl Request {
    pub fn protocol(self) -> &'static str {
        match self {
            Self::Launch => "launch",
            Self::Attach => "attach",
        }
    }

    pub fn parse(request: &str) -> Option<Self> {
        match request {
            "launch" => Some(Self::Launch),
            "attach" => Some(Self::Attach),
            _ => None,
        }
    }
}

pub(super) enum Plan {
    Immediate(Launch),
    Cargo { build: RunConfig, launch: Launch },
}

pub(super) fn plan(root: &Path, config: &RunConfig, js_port: &str) -> Result<Plan, String> {
    let dir = working_directory(root, config);
    if dir.to_str().is_none() {
        return Err("The debug adapter requires a UTF-8 working directory.".into());
    }
    let executable = Path::new(&config.program);
    let program = executable
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if is_python(program) {
        let arguments = python_arguments(&config.args)?;
        let mut launch = python(&dir, &config.program, Request::Launch);
        launch.label = config.name.clone();
        launch.arguments = json!({
            "name": config.name,
            "type": "debugpy",
            "request": "launch",
            "cwd": dir,
            "console": "internalConsole",
            "redirectOutput": true,
            "justMyCode": true,
            "subProcess": true,
            "python": resolve_program(&dir, &config.program),
            "pythonArgs": arguments.options,
            "args": arguments.args,
            "env": python_environment(config)
        });
        launch.arguments[arguments.target_key] = json!(arguments.target);
        return Ok(Plan::Immediate(launch));
    }
    if program == "cargo" {
        return cargo_plan(root, config);
    }
    if matches!(program, "node" | "npm" | "pnpm" | "yarn" | "bun") {
        if !config.inherit_env {
            return Err("Enable Include parent environment variables before using the external JavaScript debug adapter.".into());
        }
        let mut launch = javascript(js_port, Request::Launch, "pwa-node", config.name.clone())?;
        let runtime = resolve_program(&dir, &config.program);
        launch.arguments = json!({
            "name": config.name,
            "type": "pwa-node",
            "request": "launch",
            "cwd": dir,
            "console": "internalConsole",
            "runtimeExecutable": runtime,
            "runtimeArgs": config.args,
            "env": config.env,
            "autoAttachChildProcesses": true,
        });
        return Ok(Plan::Immediate(launch));
    }
    if config.kind == RunKind::Run && executable.components().count() > 1 {
        let mut launch = native(root, Request::Launch, config.name.clone());
        launch.arguments = json!({
            "program": dir.join(executable),
            "cwd": dir,
            "args": config.args,
            "env": config.env,
        });
        set_native_inheritance(&mut launch, config);
        return Ok(Plan::Immediate(launch));
    }
    Err("Choose a Python, Cargo run or test, Node.js, package script, or native executable configuration.".into())
}

pub(super) fn python(root: &Path, interpreter: &str, request: Request) -> Launch {
    Launch {
        endpoint: Endpoint::Process {
            program: resolve_program(root, interpreter),
            args: vec!["-m".into(), "debugpy.adapter".into()],
            cwd: root.to_owned(),
        },
        adapter_id: "debugpy",
        request,
        terminate_debuggee: request == Request::Launch,
        arguments: json!({}),
        label: "Python".into(),
        help: "Install debugpy in the project's Python environment with python -m pip install debugpy.",
    }
}

pub(super) fn native(root: &Path, request: Request, label: String) -> Launch {
    let (program, args) = if let Some(program) = std::env::var_os("SILL_LLDB_DAP") {
        (PathBuf::from(program), Vec::new())
    } else if cfg!(target_os = "macos") {
        (PathBuf::from("xcrun"), vec!["lldb-dap".into()])
    } else {
        (PathBuf::from("lldb-dap"), Vec::new())
    };
    Launch {
        endpoint: Endpoint::Process {
            program,
            args,
            cwd: root.to_owned(),
        },
        adapter_id: "lldb",
        request,
        terminate_debuggee: request == Request::Launch,
        arguments: json!({}),
        label,
        help: "Install lldb-dap (from Xcode on macOS), or set SILL_LLDB_DAP to its executable path.",
    }
}

pub(super) fn javascript(
    port: &str,
    request: Request,
    adapter_id: &'static str,
    label: String,
) -> Result<Launch, String> {
    Ok(Launch {
        endpoint: Endpoint::Tcp(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            parse_port(port)?,
        )),
        adapter_id,
        request,
        terminate_debuggee: request == Request::Launch,
        arguments: json!({}),
        label,
        help: "Start Microsoft's standalone js-debug DAP server on 127.0.0.1. Use the same Adapter port in Debug.",
    })
}

pub(super) fn parse_port(value: &str) -> Result<u16, String> {
    value
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&value| value > 0)
        .ok_or_else(|| "Enter a port between 1 and 65535.".into())
}

fn working_directory(root: &Path, config: &RunConfig) -> PathBuf {
    root.join(&config.cwd)
}

fn resolve_program(root: &Path, command: &str) -> PathBuf {
    let path = PathBuf::from(command);
    if path.components().count() > 1 {
        root.join(path)
    } else {
        path
    }
}

fn is_python(program: &str) -> bool {
    program.strip_prefix("python").is_some_and(|suffix| {
        suffix.is_empty()
            || suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
    })
}

fn python_environment(config: &RunConfig) -> Value {
    let mut environment = serde_json::Map::new();
    if !config.inherit_env {
        for (key, _) in std::env::vars_os() {
            if let Ok(key) = key.into_string() {
                let key = if cfg!(windows) {
                    key.to_uppercase()
                } else {
                    key
                };
                environment.insert(key, Value::Null);
            }
        }
    }
    for (key, value) in &config.env {
        let key = if cfg!(windows) {
            key.to_uppercase()
        } else {
            key.clone()
        };
        environment.insert(key, json!(value));
    }
    Value::Object(environment)
}

fn set_native_inheritance(launch: &mut Launch, config: &RunConfig) {
    if !config.inherit_env {
        launch.arguments["preRunCommands"] = json!(["settings set target.inherit-env false"]);
    }
}

struct PythonArguments<'a> {
    options: &'a [String],
    target_key: &'static str,
    target: &'a str,
    args: &'a [String],
}

fn python_arguments(args: &[String]) -> Result<PythonArguments<'_>, String> {
    let mut index = 0;
    while let Some(argument) = args.get(index) {
        let rest = &args[index + 1..];
        let (key, target, target_args) = match argument.as_str() {
            "-m" => {
                let Some((module, args)) = rest.split_first() else {
                    break;
                };
                ("module", module.as_str(), args)
            }
            "--" => {
                let Some((file, args)) = rest.split_first() else {
                    break;
                };
                ("program", file.as_str(), args)
            }
            "-W" | "-X" if !rest.is_empty() => {
                index += 2;
                continue;
            }
            option if option.starts_with('-') && option != "-" && option != "-c" => {
                index += 1;
                continue;
            }
            program if !program.starts_with('-') => ("program", program, rest),
            _ => break,
        };
        return Ok(PythonArguments {
            options: &args[..index],
            target_key: key,
            target,
            args: target_args,
        });
    }
    Err("Python debugging requires a script path or a module selected with -m.".into())
}

pub(super) fn cargo_plan(root: &Path, config: &RunConfig) -> Result<Plan, String> {
    let (cargo_args, runtime_args) = match config.args.iter().position(|arg| arg == "--") {
        Some(index) => (&config.args[..index], &config.args[index + 1..]),
        None => (config.args.as_slice(), &[][..]),
    };
    let Some(command) = cargo_args
        .iter()
        .position(|arg| arg == "run" || arg == "test")
    else {
        return Err("Choose a Cargo run or test configuration to debug.".into());
    };
    let mut build = config.clone();
    build.kind = RunKind::Build;
    build.name = format!("Building for {}", config.name);
    build.args.truncate(command);
    if cargo_args[command] == "test" {
        build.args.extend(["test".into(), "--no-run".into()]);
    } else {
        build.args.push("build".into());
    }
    let mut application_args = Vec::new();
    let mut options = cargo_args[command + 1..].iter();
    while let Some(option) = options.next() {
        if option == "--message-format" {
            options.next();
            continue;
        }
        if option.starts_with("--message-format=") || option == "--no-run" {
            continue;
        }
        if !option.starts_with('-') {
            application_args.push(option);
            application_args.extend(options);
            break;
        }
        build.args.push(option.clone());
        if matches!(
            option.as_str(),
            "-p" | "--package"
                | "--exclude"
                | "--bin"
                | "--example"
                | "--test"
                | "--bench"
                | "--manifest-path"
                | "--target"
                | "--target-dir"
                | "-F"
                | "--features"
                | "--profile"
                | "-j"
                | "--jobs"
                | "--config"
                | "-Z"
                | "--color"
                | "--lockfile-path"
        ) && let Some(value) = options.next()
        {
            build.args.push(value.clone());
        }
    }
    application_args.extend(runtime_args);
    build
        .args
        .push("--message-format=json-render-diagnostics".into());
    let mut launch = native(root, Request::Launch, config.name.clone());
    launch.arguments = json!({
        "cwd": working_directory(root, config),
        "args": application_args,
        "env": config.env,
    });
    set_native_inheritance(&mut launch, config);
    Ok(Plan::Cargo { build, launch })
}

pub(super) fn cargo_executable(output: impl BufRead) -> Result<PathBuf, String> {
    let mut executable = None;
    for line in output.lines() {
        let line = line.map_err(|error| error.to_string())?;
        let Some(path) = artifact_executable(&line) else {
            continue;
        };
        if executable.as_ref().is_some_and(|earlier| *earlier != path) {
            return Err("Cargo reported multiple executables. Select a single Cargo target, such as a named binary or integration test.".into());
        }
        executable = Some(path);
    }
    executable
        .ok_or_else(|| "Cargo did not report a debug executable. Check the build output.".into())
}

fn artifact_executable(line: &str) -> Option<PathBuf> {
    let artifact = serde_json::from_str::<Value>(line).ok()?;
    if artifact["reason"] != "compiler-artifact" {
        return None;
    }
    let targets = artifact["target"]["kind"].as_array()?;
    if targets.iter().any(|target| target == "custom-build") {
        return None;
    }
    artifact["executable"].as_str().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn plans_python_modules_and_keeps_interpreter_options() {
        let root = Path::new("/project");
        let config = RunConfig {
            name: "Django".into(),
            kind: RunKind::Run,
            program: ".venv/bin/python".into(),
            args: ["-u", "-X", "dev", "-m", "django", "check"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            cwd: "service".into(),
            env: BTreeMap::from([("SILL_DEBUG_FIXTURE".into(), "explicit".into())]),
            env_files: Vec::new(),
            inherit_env: false,
        };
        let Plan::Immediate(launch) = plan(root, &config, "8123").unwrap() else {
            panic!("expected Python")
        };
        assert_eq!(launch.arguments["module"], "django");
        assert_eq!(launch.arguments["args"], json!(["check"]));
        assert_eq!(launch.arguments["pythonArgs"], json!(["-u", "-X", "dev"]));
        assert_eq!(launch.arguments["env"]["SILL_DEBUG_FIXTURE"], "explicit");
        if let Some(key) = std::env::vars_os()
            .filter_map(|(key, _)| key.into_string().ok())
            .find(|key| !key.eq_ignore_ascii_case("SILL_DEBUG_FIXTURE"))
        {
            let key = if cfg!(windows) {
                key.to_uppercase()
            } else {
                key
            };
            assert_eq!(launch.arguments["env"].get(key), Some(&Value::Null));
        }
        let service = root.join("service");
        assert_eq!(launch.arguments["cwd"], json!(service));
        assert_eq!(
            launch.arguments["python"],
            json!(service.join(".venv/bin/python"))
        );
    }

    #[test]
    fn builds_selected_cargo_target_without_passing_application_arguments_to_cargo() {
        let root = Path::new("/project");
        let config = RunConfig {
            name: "Server".into(),
            kind: RunKind::Run,
            program: "cargo".into(),
            args: [
                "+nightly",
                "run",
                "--bin",
                "server",
                "--release",
                "--",
                "--port",
                "8080",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            cwd: "service".into(),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: false,
        };
        let Plan::Cargo { build, launch } = plan(root, &config, "8123").unwrap() else {
            panic!("expected Cargo")
        };
        assert!(!build.inherit_env);
        assert_eq!(
            launch.arguments["preRunCommands"],
            json!(["settings set target.inherit-env false"])
        );
        assert_eq!(
            build.args,
            [
                "+nightly",
                "build",
                "--bin",
                "server",
                "--release",
                "--message-format=json-render-diagnostics"
            ]
        );
        assert_eq!(launch.arguments["args"], json!(["--port", "8080"]));
        assert_eq!(cargo_executable(br#"{"reason":"compiler-artifact","target":{"kind":["custom-build"]},"executable":"/tmp/build-script-build"}
{"reason":"compiler-artifact","target":{"kind":["bin"]},"executable":"/project/target/release/server"}"#.as_slice()).unwrap(), Path::new("/project/target/release/server"));
    }
}
