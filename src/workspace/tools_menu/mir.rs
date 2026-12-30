use crate::{
    cargo_tools::{CargoTargetKind, CargoWorkspace},
    runner::{RunConfig, RunKind, Runner, TaskState},
    theme::{self, dialog},
};
use eframe::egui;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

const PREVIEW_BYTES: usize = 240 * 1024;

#[derive(Clone)]
struct Target {
    label: String,
    config: RunConfig,
}

#[derive(Default)]
pub(super) struct State {
    targets: Option<Vec<Target>>,
    selected: usize,
    runner: Runner,
    output_dir: Option<tempfile::TempDir>,
    reading: Option<Receiver<io::Result<[String; 2]>>>,
    outputs: Option<[String; 2]>,
    llvm: bool,
    error: Option<String>,
}

impl State {
    pub(super) fn is_open(&self) -> bool {
        self.targets.is_some()
    }

    pub(super) fn open(&mut self, cargo: &CargoWorkspace, source: &Path) {
        let nearest = cargo
            .members
            .iter()
            .filter_map(|member| member.manifest_path.parent())
            .filter(|root| source.starts_with(root))
            .max_by_key(|root| root.components().count());
        let mut targets = Vec::new();
        let mut selected = 0;
        for member in &cargo.members {
            if member.manifest_path.parent() != nearest {
                continue;
            }
            for target in &member.targets {
                let selector = match target.kind {
                    CargoTargetKind::Library => "--lib",
                    CargoTargetKind::Binary => "--bin",
                    CargoTargetKind::Example => "--example",
                    CargoTargetKind::Test => "--test",
                    CargoTargetKind::Benchmark => "--bench",
                    _ => continue,
                };
                if source == target.source_path {
                    selected = targets.len();
                }
                let base = cargo.target_config(member, target);
                let mut args = vec![
                    "rustc".into(),
                    "--locked".into(),
                    "--package".into(),
                    member.name.clone(),
                    selector.into(),
                ];
                if target.kind != CargoTargetKind::Library {
                    args.push(target.name.clone());
                }
                if let Some(position) = base.args.iter().position(|arg| arg == "--features") {
                    args.extend(base.args.iter().skip(position).take(2).cloned());
                }
                let label = format!("{} · {} ({})", member.name, target.name, target.kind);
                targets.push(Target {
                    label,
                    config: RunConfig {
                        name: "Compiler MIR and LLVM IR".into(),
                        args,
                        kind: RunKind::Build,
                        ..base
                    },
                });
            }
        }
        let error = targets.is_empty().then(|| {
            "The active file has no Cargo library, binary, example, test, or benchmark target."
                .into()
        });
        *self = Self {
            targets: Some(targets),
            selected,
            error,
            ..Self::default()
        };
    }

    fn start(&mut self, root: &Path, mut config: RunConfig) -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        config.args.extend(compiler_flags(directory.path()));
        self.runner.start(root, &config)?;
        self.output_dir = Some(directory);
        self.outputs = None;
        Ok(())
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.runner.poll();
        if self.runner.is_running() {
            if self
                .runner
                .elapsed()
                .is_some_and(|elapsed| elapsed >= Duration::from_secs(180))
            {
                self.error =
                    Some("The compiler preview timed out. Check Cargo output and retry.".into());
                self.runner.stop();
            }
            ctx.request_repaint_after(Duration::from_millis(60));
            return;
        }
        if let Some(directory) = self.output_dir.take()
            && self.runner.state() == TaskState::Succeeded
        {
            let (sender, receiver) = mpsc::sync_channel(1);
            let repaint = ctx.clone();
            let viewport = ctx.viewport_id();
            match std::thread::Builder::new()
                .name("sill-compiler-ir-preview".into())
                .spawn(move || {
                    let result =
                        read_preview(&directory.path().join("preview.mir")).and_then(|mir| {
                            read_preview(&directory.path().join("preview.ll"))
                                .map(|llvm| [mir, llvm])
                        });
                    let _ = sender.send(result);
                    repaint.request_repaint_of(viewport);
                }) {
                Ok(_) => self.reading = Some(receiver),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(result) = self
            .reading
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(io::Error::other("The compiler output reader stopped.")))
                }
                Err(TryRecvError::Empty) => None,
            })
        {
            self.reading = None;
            match result {
                Ok(outputs) => self.outputs = Some(outputs),
                Err(error) => self.error = Some(format!("Couldn’t read compiler output. {error}")),
            }
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context, root: &Path, dirty: bool) {
        if self.targets.is_none() {
            return;
        }
        self.poll(ctx);
        let Some(targets) = &self.targets else { return };
        let running = self.runner.is_running();
        let busy = running || self.reading.is_some();
        let response = dialog::show(ctx, egui::Id::new("workspace-mir-llvm"), 740.0, |ui| {
            let close = dialog::header(ui, "Show MIR For LLVM Evaluation");
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("compiler-ir-target")
                    .selected_text(
                        targets
                            .get(self.selected)
                            .map_or("No Cargo target", |target| target.label.as_str()),
                    )
                    .show_ui(ui, |ui| {
                        for (index, target) in targets.iter().enumerate() {
                            ui.selectable_value(&mut self.selected, index, &target.label);
                        }
                    });
            });
            ui.label("Compare MIR and LLVM IR emitted by the selected Cargo target’s compiler.");
            if dirty {
                ui.label("Save open Rust sources and Cargo manifests before compiling.");
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if running {
                ui.label(self.runner.status());
            }
            if self.reading.is_some() {
                ui.spinner();
            }
            if let Some(outputs) = &self.outputs {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.llvm, false, "MIR");
                    ui.selectable_value(&mut self.llvm, true, "LLVM IR");
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(outputs[usize::from(self.llvm)].clone());
                    }
                });
                egui::ScrollArea::both().max_height(280.0).show(ui, |ui| {
                    ui.monospace(&outputs[usize::from(self.llvm)]);
                });
            } else if !self.runner.output().is_empty() {
                egui::ScrollArea::both().max_height(220.0).show(ui, |ui| {
                    ui.monospace(self.runner.output());
                });
            }
            let (run, stop) = dialog::footer(ui, |ui| {
                let run = theme::primary_action(
                    ui,
                    !busy && !dirty && !targets.is_empty(),
                    "Generate Compiler IR",
                )
                .clicked();
                let stop = running && ui.button("Stop").clicked();
                (run, stop)
            });
            (close, run, stop)
        });
        if response.inner.0 || response.should_close() {
            *self = Self::default();
        } else if response.inner.2 {
            self.runner.stop();
        } else if response.inner.1
            && let Some(config) = self
                .targets
                .as_ref()
                .and_then(|targets| targets.get(self.selected))
                .map(|target| target.config.clone())
        {
            self.error = self
                .start(root, config)
                .err()
                .map(|error| error.to_string());
        }
    }
}

fn compiler_flags(directory: &Path) -> [String; 2] {
    [
        "--".into(),
        format!(
            "--emit=mir={},llvm-ir={}",
            directory.join("preview.mir").display(),
            directory.join("preview.ll").display()
        ),
    ]
}

fn read_preview(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > PREVIEW_BYTES;
    bytes.truncate(PREVIEW_BYTES);
    let mut result = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        result.push_str("\n\n[Preview truncated at 240 KiB]\n");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    #[ignore = "requires Cargo and rustc on PATH"]
    fn emits_real_mir_and_llvm_ir_without_executing_the_crate() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir(root.join("src"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"sill_mir_fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn add(left: i32, right: i32) -> i32 { left + right }\n",
        )?;
        let status = Command::new("cargo")
            .current_dir(root)
            .args(["generate-lockfile", "--offline"])
            .status()?;
        assert!(status.success());
        let flags = compiler_flags(root);
        let output = Command::new("cargo")
            .current_dir(root)
            .args(["rustc", "--locked", "--offline", "--lib"])
            .args(flags)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(read_preview(&root.join("preview.mir"))?.contains("fn add("));
        assert!(read_preview(&root.join("preview.ll"))?.contains("define"));
        Ok(())
    }
}
