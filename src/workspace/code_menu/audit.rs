use crate::{
    project::package_manager,
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

pub(super) struct Audit {
    loading: Option<Receiver<Result<RunConfig, String>>>,
    config: Option<RunConfig>,
    runner: Runner,
    error: Option<String>,
}

impl Audit {
    pub(super) fn open(root: PathBuf, active: Option<PathBuf>, ctx: &egui::Context) -> Self {
        let (sender, receiver) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        let result = std::thread::Builder::new()
            .name("sill-dependency-audit-discovery".into())
            .spawn(move || {
                let _ = sender.send(find_manifest(&root, active.as_deref()));
                repaint.request_repaint_of(viewport);
            });
        Self {
            loading: result.as_ref().ok().map(|_| receiver),
            config: None,
            runner: Runner::default(),
            error: result.err().map(|error| error.to_string()),
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context, root: &Path) -> bool {
        if let Some(loading) = &self.loading {
            let result = match loading.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("Dependency discovery stopped.".into()))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.loading = None;
                match result {
                    Ok(config) => self.config = Some(config),
                    Err(error) => self.error = Some(error),
                }
            }
        }
        self.runner.poll();
        if self.runner.is_running() {
            if self
                .runner
                .elapsed()
                .is_some_and(|elapsed| elapsed >= Duration::from_secs(120))
            {
                self.runner.stop();
                self.error =
                    Some("The audit timed out. Check the registry connection and retry.".into());
            }
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        let response = dialog::show(ctx, egui::Id::new("dependency-audit"), 650.0, |ui| {
            let close = dialog::header(ui, "Vulnerable Dependencies");
            if self.loading.is_some() {
                ui.label("Looking for a dependency lockfile…");
            }
            if let Some(config) = &self.config {
                ui.monospace(format!("{} {}", config.program, config.args.join(" ")));
                ui.label(format!(
                    "Package directory {}",
                    if config.cwd.as_os_str().is_empty() {
                        root.display().to_string()
                    } else {
                        config.cwd.display().to_string()
                    }
                ));
                ui.label(
                    "The audit sends package and version information to the configured registry.",
                );
            }
            if let Some(message) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            let state = self.runner.state();
            if state != TaskState::Ready {
                if state == TaskState::Failed && self.error.is_none() {
                    ui.label(
                        "The audit reported findings or encountered an error. Review its output.",
                    );
                } else {
                    ui.label(self.runner.status());
                }
            }
            if !self.runner.output().is_empty() {
                egui::ScrollArea::both().max_height(240.0).show(ui, |ui| {
                    ui.monospace(self.runner.output());
                });
            }
            let (run, stop) = dialog::footer(ui, |ui| {
                let run = theme::primary_action(
                    ui,
                    self.config.is_some() && !self.runner.is_running(),
                    "Run Audit",
                )
                .clicked();
                let stop = self.runner.is_running() && ui.button("Stop").clicked();
                if !self.runner.output().is_empty() && ui.button("Copy Output").clicked() {
                    ui.ctx().copy_text(self.runner.output().to_owned());
                }
                (run, stop)
            });
            (close, run, stop)
        });
        if response.inner.1
            && let Some(config) = &self.config
        {
            self.error = self
                .runner
                .start(root, config)
                .err()
                .map(|error| format!("Couldn’t run {}. {error}", config.program));
        }
        if response.inner.2 {
            self.runner.stop();
        }
        response.inner.0 || response.should_close()
    }
}

fn find_manifest(root: &Path, active: Option<&Path>) -> Result<RunConfig, String> {
    let directory = active
        .and_then(Path::parent)
        .filter(|path| path.starts_with(root))
        .unwrap_or(root);
    for folder in directory
        .ancestors()
        .take_while(|folder| folder.starts_with(root))
    {
        let manifest = folder.join("package.json");
        if !regular(&manifest) {
            continue;
        }
        let mut contents = String::new();
        File::open(manifest)
            .and_then(|file| file.take(1024 * 1024 + 1).read_to_string(&mut contents))
            .map_err(|error| format!("Couldn’t read package.json. {error}"))?;
        if contents.len() > 1024 * 1024 {
            return Err("The package manifest exceeds 1 MiB.".into());
        }
        let package: serde_json::Value = serde_json::from_str(&contents)
            .map_err(|error| format!("Fix package.json before auditing. {error}"))?;
        let program = package_manager(folder, &package);
        let locks: &[&str] = match program {
            "pnpm" => &["pnpm-lock.yaml"],
            "yarn" => &["yarn.lock"],
            "bun" => &["bun.lock", "bun.lockb"],
            _ => &["npm-shrinkwrap.json", "package-lock.json"],
        };
        if !locks.iter().any(|lock| regular(&folder.join(lock))) {
            continue;
        }
        let yarn_modern = program == "yarn" && is_yarn_modern(folder, &package)?;
        let args: &[&str] = if yarn_modern {
            &["npm", "audit", "--all", "--recursive"]
        } else {
            &["audit"]
        };
        return Ok(RunConfig {
            name: "Dependency audit".into(),
            kind: RunKind::Run,
            program: program.into(),
            args: args.iter().map(|arg| (*arg).into()).collect(),
            cwd: folder.strip_prefix(root).unwrap_or(folder).to_owned(),
            env: Default::default(),
            env_files: Vec::new(),
            inherit_env: true,
        });
    }
    Err("Open a package with a saved npm, pnpm, Yarn, or Bun lockfile.".into())
}

fn regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

fn is_yarn_modern(folder: &Path, package: &serde_json::Value) -> Result<bool, String> {
    if let Some(major) = package["packageManager"].as_str().and_then(|value| {
        value
            .strip_prefix("yarn@")?
            .split('.')
            .next()?
            .parse::<u32>()
            .ok()
    }) {
        return Ok(major > 1);
    }
    let mut buffer = [0; 4096];
    let length = File::open(folder.join("yarn.lock"))
        .and_then(|mut lock| lock.read(&mut buffer))
        .map_err(|error| format!("Couldn’t read yarn.lock. {error}"))?;
    Ok(String::from_utf8_lossy(&buffer[..length])
        .lines()
        .any(|line| line.starts_with("__metadata:")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_workspace_lock_without_installing_or_fixing_packages() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let child = project.join("packages/editor");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("package.json"), "{}").unwrap();
        fs::write(
            project.join("package.json"),
            r#"{"packageManager":"yarn@4.9.0"}"#,
        )
        .unwrap();
        fs::write(project.join("yarn.lock"), "__metadata:\n  version: 8\n").unwrap();
        let command = find_manifest(project, Some(&child.join("index.ts"))).unwrap();
        assert_eq!(command.program, "yarn");
        assert_eq!(command.args, ["npm", "audit", "--all", "--recursive"]);
        assert!(command.cwd.as_os_str().is_empty());
    }
}
