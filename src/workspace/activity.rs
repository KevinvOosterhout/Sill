use super::{StopTarget, Workspace, view_appearance::sampling::peak_memory_bytes};
use crate::theme::dialog;
use eframe::egui;

#[derive(Default)]
pub(super) struct Activity {
    pub open: bool,
    pub report: Option<String>,
}
impl Workspace {
    pub(super) fn diagnostics(&self) -> String {
        let (files, dirs, symbols, watching) = self.search.index_stats();
        let (servers, installs) = self.intelligence.activity();
        let (formatting, tool) = self.developer_tools.activity();
        let g = self.trust.grants;
        // Allow-list only structured counters. No log text, paths, command lines or environment.
        serde_json::to_string_pretty(&serde_json::json!({
            "sill":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"architecture":std::env::consts::ARCH,
            "peak_memory_bytes":peak_memory_bytes(),
            "index":{"entries":files,"directories":dirs,"cached_files":symbols,"watching":watching,"paused":self.search.index_paused()},
            "editor":{"open":self.editor.documents().len(),"dirty":self.editor.dirty_paths().len(),"saving":self.editor.autosaving()},
            "tools":{"language_servers":servers,"installations":installs,"formatter":formatting,"command":tool,"tasks":self.stop_targets().count(),"git_busy":self.git.has_cancellable_task()},
            "configuration":{"invalid_tasks":self.project.config_error.is_some(),"configurations":self.project.configs.len(),"permissions":g},
            "recent_events":self.notifications.diagnostics()
        })).unwrap_or_default()
    }

    pub(super) fn activity_ui(&mut self, ctx: &egui::Context) {
        if !self.activity.open {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        let response = dialog::show(ctx, egui::Id::new("activity"), 640., |ui| {
            let close = dialog::header(ui, "Activity Monitor");
            if let Some(report) = &self.activity.report {
                ui.label("Review before copying. Event text, file names, commands and environment values are excluded.");
                egui::ScrollArea::vertical()
                    .max_height(310.)
                    .show(ui, |ui| {
                        ui.monospace(report);
                    });
                if ui.button("Copy diagnostics JSON").clicked() {
                    ctx.copy_text(report.clone());
                }
                if ui.button("Back to activity").clicked() {
                    self.activity.report = None;
                }
                return close;
            }
            if let Some(bytes) = peak_memory_bytes() {
                ui.label(format!(
                    "Sill process · {} MiB peak resident memory",
                    bytes / 1048576
                ));
            }
            let (_, _, symbols, online) = self.search.index_stats();
            let text: usize = self
                .editor
                .documents()
                .iter()
                .map(|d| d.text.len() + d.saved_text().len())
                .sum();
            ui.label(format!(
                "Editor text and saved versions · {} KiB · {symbols}/8192 cached symbol files",
                text / 1024
            ));
            ui.label(self.search.index_status());
            ui.horizontal_wrapped(|ui| {
                let paused = self.search.index_paused();
                if ui
                    .button(if paused {
                        "Resume indexing"
                    } else {
                        "Pause indexing"
                    })
                    .clicked()
                {
                    self.search.pause_index(!paused);
                }
                if ui.button("Rebuild index").clicked() {
                    self.search.rebuild();
                }
                ui.weak(if online {
                    "Filesystem events active"
                } else if paused {
                    "Paused"
                } else {
                    "Periodic scan"
                });
            });
            let (servers, installs) = self.intelligence.activity();
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{servers} language servers · {installs} installing"
                ));
                let stopped = self.intelligence.power_save();
                if ui
                    .add_enabled(
                        self.trust.grants.servers,
                        egui::Button::new(if stopped {
                            "Resume language tools"
                        } else {
                            "Suspend language tools"
                        }),
                    )
                    .clicked()
                {
                    self.intelligence.set_power_save(!stopped);
                }
            });
            let (formatter, command) = self.developer_tools.activity();
            if formatter && ui.button("Cancel formatting and checks").clicked() {
                self.developer_tools.stop_formatter();
                self.after_save = None;
            }
            if command && ui.button("Stop developer command").clicked() {
                self.developer_tools.stop_command();
            }
            if self.git.has_cancellable_task() && ui.button("Cancel Git operation").clicked() {
                self.git.cancel_activity();
            }
            if self.editor.autosaving() {
                ui.label("Saving files…");
            }
            egui::ScrollArea::vertical()
                .max_height(145.)
                .show(ui, |ui| {
                    for target in self.stop_targets().collect::<Vec<_>>() {
                        let name = match target {
                            StopTarget::Debug => "Debug session".into(),
                            StopTarget::Output(kind) => self
                                .output_task_name(kind)
                                .map_or_else(|| kind.to_string(), str::to_owned),
                            StopTarget::Run(id) => self.runs.get(id).unwrap().name().into(),
                        };
                        if ui.button(format!("Stop {name}")).clicked() {
                            self.stop_target(target);
                        }
                    }
                });
            if ui.button("Collect Troubleshooting Information").clicked() {
                self.activity.report = Some(self.diagnostics());
            }
            close
        });
        if response.inner || response.should_close() {
            self.activity = Default::default();
            self.editor.focus();
        }
    }
}

#[test]
fn diagnostics_exclude_project_and_error_contents() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut w = Workspace::new(crate::project::Project::open(dir.path())?);
    w.project.config_error = Some("private secret".into());
    w.notifications
        .record(Some("Failed private secret"), None, &w.tasks, &w.runs);
    let s = w.diagnostics();
    assert!(s.contains("Failure") && !s.contains("secret") && !s.contains(&w.project.name));
    Ok(())
}
