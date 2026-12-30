use super::{Runner, TASK_KINDS, TaskState};
use eframe::egui;
use std::{collections::VecDeque, time::Instant};

#[derive(Default)]
pub(super) struct History {
    messages: VecDeque<(Instant, String)>,
    previous: [Option<String>; 2],
    states: [TaskState; 3],
    runs: std::collections::HashMap<super::run_sessions::RunId, TaskState>,
    filter: String,
}

impl History {
    fn push(&mut self, message: &str) {
        self.messages
            .push_front((Instant::now(), message.chars().take(2048).collect()));
        self.messages.truncate(100);
    }

    pub(super) fn diagnostics(&self) -> Vec<String> {
        self.messages
            .iter()
            .take(30)
            .map(|(time, text)| {
                let category = if text.contains("timed out") {
                    "Timeout"
                } else if text.contains("failed") || text.contains("Failed") {
                    "Failure"
                } else if text.contains("Stopped") {
                    "Stopped"
                } else if text.contains("Running") {
                    "Started"
                } else {
                    "Notification"
                };
                format!("{} seconds ago · {category}", time.elapsed().as_secs())
            })
            .collect()
    }
    pub(super) fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub(super) fn dismiss(&mut self, all: bool) {
        if all {
            self.messages.clear();
        } else {
            self.messages.pop_back();
        }
    }

    pub(super) fn record(
        &mut self,
        error: Option<&str>,
        git: Option<&str>,
        tasks: &[Runner; 3],
        runs: &super::run_sessions::Runs,
    ) {
        for (index, value) in [error, git].into_iter().enumerate() {
            let value = value.map(|s| {
                let mut end = s.len().min(2048);
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                &s[..end]
            });
            if self.previous[index].as_deref() != value {
                self.previous[index] = value.map(str::to_owned);
                if let Some(text) = value {
                    self.push(text);
                }
            }
        }
        self.runs.retain(|id, _| runs.get(*id).is_some());
        for run in runs.iter() {
            let state = run.state();
            if self.runs.insert(run.id, state) != Some(state) && state != TaskState::Ready {
                self.push(&format!("Run · {} · {state:?}", run.name()));
            }
        }
        for (index, task) in tasks.iter().enumerate() {
            let state = task.state();
            if self.states[index] != state {
                self.states[index] = state;
                if state != TaskState::Ready {
                    self.push(&format!(
                        "{} · {} · {state:?}",
                        TASK_KINDS[index],
                        task.task_name().unwrap_or("Task")
                    ));
                }
            }
        }
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui) {
        ui.weak("Workspace errors, Git messages and tasks in this window. Keeps the latest 100 events until you close the project.");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter notifications"));
            if ui.button("Clear history").clicked() {
                self.messages.clear();
            }
        });
        let filter = self.filter.to_lowercase();
        let mut shown = false;
        for (when, message) in &self.messages {
            if !filter.is_empty() && !message.to_lowercase().contains(&filter) {
                continue;
            }
            shown = true;
            ui.separator();
            ui.horizontal(|ui| {
                let seconds = when.elapsed().as_secs();
                ui.weak(format!("{}m {}s ago", seconds / 60, seconds % 60));
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(message.clone());
                }
            });
            ui.label(message);
        }
        if !shown {
            ui.weak("No notifications to display.");
        }
    }
}
