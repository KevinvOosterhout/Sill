use super::{Command, Scope, Search, command_aliases, name_score};
use eframe::egui;
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ActionHistory {
    favorites: Vec<String>,
    recent: Vec<String>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Shortcuts,
    Favorites,
    Recent,
}

impl Search {
    pub(crate) fn show_shortcuts(&mut self) {
        self.show(Scope::Actions, false, None);
        self.queries[Scope::Actions as usize].clear();
        self.action_filter = Filter::Shortcuts;
    }
}

impl ActionHistory {
    pub(crate) fn restore(&mut self, saved: Self) {
        for name in saved.favorites {
            if self.favorites.len() >= 64 {
                break;
            }
            if name.len() <= 256 && !self.favorite(&name) {
                self.favorites.push(name);
            }
        }
        for name in saved.recent {
            if self.recent.len() >= 20 {
                break;
            }
            if name.len() <= 256 && !self.recent.contains(&name) {
                self.recent.push(name);
            }
        }
    }

    pub(crate) fn record(&mut self, name: &str) {
        if matches!(
            name,
            "Find Action…" | "Search Everywhere…" | "Keyboard Shortcuts…"
        ) || self.recent.first().is_some_and(|s| s == name)
        {
            return;
        }
        self.recent.retain(|s| s != name);
        self.recent.insert(0, name.into());
        self.recent.truncate(20);
    }

    pub(super) fn favorite(&self, name: &str) -> bool {
        self.favorites.iter().any(|s| s == name)
    }

    pub(super) fn favorite_control(&mut self, ui: &mut egui::Ui, name: &str) -> bool {
        let favorite = self.favorite(name);
        let allowed = favorite || self.favorites.len() < 64;
        let label = if favorite {
            "Remove favorite"
        } else {
            "Add favorite"
        };
        let clicked = ui
            .add_enabled(allowed, egui::Button::new(label))
            .on_disabled_hover_text("Remove a favorite to make room. Each project can have 64.")
            .on_hover_text(format!("{label} · {name} (Alt+F)"))
            .clicked();
        if allowed
            && (clicked || ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::F)))
        {
            if favorite {
                self.favorites.retain(|s| s != name);
            } else {
                self.favorites.push(name.into());
            }
            return true;
        }
        false
    }

    pub(super) fn matches<A>(
        &self,
        command: &Command<A>,
        query: &str,
        filter: Filter,
    ) -> Option<(u8, usize)> {
        let recent = self.recent.iter().position(|name| name == command.name);
        let favorite = self.favorite(command.name);
        match filter {
            Filter::Shortcuts if command.shortcut.is_empty() => return None,
            Filter::Favorites if !favorite => return None,
            Filter::Recent if recent.is_none() => return None,
            _ => {}
        }
        let score = if query.trim().is_empty() {
            0
        } else {
            name_score(command.name, query)
                .or_else(|| name_score(command_aliases(command.name), query).map(|score| score + 2))
                .or_else(|| shortcut_matches(&command.shortcut, query).then_some(1))?
        };
        let rank = if filter != Filter::Recent && favorite {
            0
        } else {
            recent.map_or(22, |i| i + 1)
        };
        Some((score, rank))
    }
}

fn shortcut_matches(keys: &str, query: &str) -> bool {
    fn normalized(text: &str) -> String {
        text.to_lowercase()
            .replace("cmd/ctrl", "mod")
            .replace("⌘", "cmd+")
            .replace("⇧", "shift+")
            .replace("⌥", "alt+")
            .replace("⌃", "ctrl+")
            .replace("command", "cmd")
            .replace("control", "ctrl")
            .replace("option", "alt")
            .replace([' ', '+'], "")
    }
    let keys = normalized(keys);
    let query = normalized(query);
    !query.is_empty()
        && (keys.contains(&query)
            || (keys.contains("mod")
                && ["cmd", "ctrl"]
                    .iter()
                    .any(|k| keys.replace("mod", k).contains(&query))))
}

impl Filter {
    pub(super) fn ui(&mut self, ui: &mut egui::Ui) -> bool {
        let old = *self;
        for (filter, label) in [
            (Self::All, "All actions"),
            (Self::Shortcuts, "Shortcuts"),
            (Self::Favorites, "Favorites"),
            (Self::Recent, "Recent"),
        ] {
            ui.selectable_value(self, filter, label);
        }
        old != *self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_history_is_bounded_and_respects_the_current_keymap() {
        let mut history = ActionHistory::default();
        for n in 0..50 {
            history.record(&format!("Command {n}"));
        }
        history.record("Command 40");
        assert_eq!(history.recent.len(), 20);
        assert_eq!(history.recent[0], "Command 40");
        history.favorites.push("Go to Test".into());
        let mut restored = ActionHistory::default();
        restored.restore(serde_json::from_slice(&serde_json::to_vec(&history).unwrap()).unwrap());
        let mut cmd = Command {
            name: "Go to Test",
            shortcut: "⌘⇧T".into(),
            action: (),
            enabled: true,
            disabled_reason: None,
        };
        assert!(
            restored
                .matches(&cmd, "cmd+shift+t", Filter::Shortcuts)
                .is_some()
        );
        assert!(restored.matches(&cmd, "test", Filter::Favorites).is_some());
        assert!(restored.matches(&cmd, "", Filter::Recent).is_none());
        cmd.shortcut.clear();
        assert!(restored.matches(&cmd, "test", Filter::Shortcuts).is_none());
        assert!(!ActionHistory::default().favorite(cmd.name));
    }
}
