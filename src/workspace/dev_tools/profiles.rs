use super::*;
use serde::{Deserialize, Serialize};
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Profile {
    changed: bool,
    errors: bool,
    levels: BTreeMap<String, Level>,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Level {
    #[default]
    Default,
    Error,
    Warning,
    Info,
    Off,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Profiles {
    name: String,
    profiles: BTreeMap<String, Profile>,
}
type Snapshot = (Profiles, Option<Vec<u8>>);
#[derive(Default)]
pub(super) struct Settings {
    saved: Profiles,
    draft: Profiles,
    new_name: String,
    rule: String,
    previous: Option<Vec<u8>>,
    pending: Option<Receiver<io::Result<Snapshot>>>,
    error: Option<String>,
    hidden: std::collections::BTreeSet<(PathBuf, u32, String)>,
    by_rule: bool,
    filter: String,
    visible: Option<std::sync::Arc<Vec<(usize, &'static str)>>>,
    git_revision: u64,
}

fn update(root: &Path, change: Option<Snapshot>) -> io::Result<Snapshot> {
    use crate::workspace::file_menu::settings::{Stored, read};
    let path = root.join(".sill/inspections.json");
    let Stored {
        mut value,
        previous,
    }: Stored<Profiles> = match change {
        Some((value, previous)) => Stored { value, previous }.save(&path)?,
        None => read(&path)?,
    };
    if value.name.is_empty() {
        value.name = "Default".into();
    }
    value.profiles.entry(value.name.clone()).or_default();
    Ok((value, previous))
}

impl Settings {
    pub(super) fn new(root: &Path) -> Self {
        let mut settings = Self::default();
        settings.begin(root, false);
        settings
    }
    fn begin(&mut self, root: &Path, save: bool) {
        let change = save.then(|| (self.draft.clone(), self.previous.clone()));
        let root = root.to_owned();
        let (sender, receiver) = mpsc::channel();
        self.pending = Some(receiver);
        std::thread::spawn(move || {
            let _ = sender.send(update(&root, change));
        });
    }
    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else { return };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err(io::Error::other("Inspection settings worker stopped."))
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(80));
                return;
            }
        };
        self.pending = None;
        match result {
            Ok((profiles, previous)) => {
                self.error = None;
                self.previous = previous;
                self.invalidate();
                self.saved = profiles.clone();
                self.draft = profiles;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }
    pub(super) fn invalidate(&mut self) {
        self.visible = None;
    }

    pub(super) fn visible(
        &mut self,
        findings: &[Finding],
        git: &crate::git::GitPanel,
    ) -> std::sync::Arc<Vec<(usize, &'static str)>> {
        if self.git_revision != git.status_revision
            && self
                .saved
                .profiles
                .get(&self.saved.name)
                .is_some_and(|p| p.changed)
        {
            self.invalidate();
        }
        self.git_revision = git.status_revision;
        if let Some(visible) = &self.visible {
            return visible.clone();
        }
        let filter = self.filter.to_lowercase();
        let mut visible: Vec<_> = findings
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let severity = self.severity(item, git)?;
                (filter.is_empty()
                    || item.rule.to_lowercase().contains(&filter)
                    || item.message.to_lowercase().contains(&filter)
                    || item.path.to_string_lossy().to_lowercase().contains(&filter))
                .then_some((index, severity))
            })
            .collect();
        if self.by_rule {
            visible.sort_by_key(|(index, _)| (&findings[*index].rule, &findings[*index].path));
        }
        let visible = std::sync::Arc::new(visible);
        self.visible = Some(visible.clone());
        visible
    }

    fn severity(&self, item: &Finding, git: &crate::git::GitPanel) -> Option<&'static str> {
        let Some(profile) = self.saved.profiles.get(&self.saved.name) else {
            return Some(item.severity);
        };
        if profile.changed && !git.changed(&item.path)
            || !self.hidden.is_empty()
                && self.hidden.contains(&(
                    item.path.clone(),
                    item.range.start.line,
                    item.rule.clone(),
                ))
        {
            return None;
        }
        let severity = match profile
            .levels
            .get(&item.rule)
            .or_else(|| profile.levels.get(item.tool))
            .copied()
            .unwrap_or_default()
        {
            Level::Off => return None,
            Level::Default => item.severity,
            Level::Error => "Error",
            Level::Warning => "Warning",
            Level::Info => "Info",
        };
        (!profile.errors || severity == "Error").then_some(severity)
    }
    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.strong(&self.saved.name);
            if self
                .saved
                .profiles
                .get(&self.saved.name)
                .is_some_and(|p| p.changed)
            {
                ui.label("Git changes only");
            }
            let group = ui.checkbox(&mut self.by_rule, "Group by rule");
            let filter = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .desired_width(150.)
                    .hint_text("Filter findings"),
            );
            if group.changed() || filter.changed() {
                self.invalidate();
            }
            if !self.hidden.is_empty() && ui.button("Show hidden").clicked() {
                self.invalidate();
                self.hidden.clear()
            }
        });
        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
    }
    pub(super) fn suppress(&mut self, item: &Finding) {
        self.invalidate();
        self.hidden
            .insert((item.path.clone(), item.range.start.line, item.rule.clone()));
    }
    fn ui(&mut self, ui: &mut egui::Ui, root: &Path, findings: &[Finding]) {
        if self.pending.is_some() {
            ui.spinner();
            return;
        }
        if let Some(err) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        if ui.button("Reload from disk").clicked() {
            self.begin(root, false);
            return;
        }
        if self.saved.name.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for key in self.draft.profiles.keys() {
                ui.selectable_value(&mut self.draft.name, key.clone(), key);
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_name)
                    .hint_text("Profile name")
                    .char_limit(64)
                    .desired_width(165.),
            );
            let name = self.new_name.trim();
            if ui
                .add_enabled(
                    !name.is_empty() && !self.draft.profiles.contains_key(name),
                    egui::Button::new("Duplicate profile"),
                )
                .clicked()
            {
                self.draft
                    .profiles
                    .insert(name.into(), self.draft.profiles[&self.draft.name].clone());
                self.draft.name = name.into();
                self.new_name.clear();
            }
        });
        let profile = self.draft.profiles.get_mut(&self.draft.name).unwrap();
        ui.checkbox(&mut profile.changed, "Show findings in Git changes only");
        ui.checkbox(&mut profile.errors, "Show errors only");
        ui.weak("Checks run with project dependencies. Filters and severity overrides apply to the report.");
        let rules: std::collections::BTreeSet<_> = Inspector::ALL
            .iter()
            .map(|t| t.name())
            .chain(findings.iter().map(|item| item.rule.as_str()))
            .chain(profile.levels.keys().map(String::as_str))
            .map(str::to_owned)
            .collect();
        ui.add(egui::TextEdit::singleline(&mut self.rule).hint_text("Filter rules and tools"));
        let query = self.rule.to_lowercase();
        for key in rules
            .into_iter()
            .filter(|key| key.to_lowercase().contains(&query))
            .take(100)
        {
            let mut level = profile.levels.get(&key).copied().unwrap_or_default();
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt(("severity", &key))
                    .selected_text(format!("{level:?}"))
                    .show_ui(ui, |ui| {
                        for option in [
                            Level::Default,
                            Level::Error,
                            Level::Warning,
                            Level::Info,
                            Level::Off,
                        ] {
                            ui.selectable_value(&mut level, option, format!("{option:?}"));
                        }
                    });
                ui.label(&key);
            });
            if level == Level::Default {
                profile.levels.remove(&key);
            } else {
                profile.levels.insert(key, level);
            }
        }
        if ui
            .add_enabled(
                self.saved != self.draft,
                egui::Button::new("Apply inspection profile"),
            )
            .clicked()
        {
            self.begin(root, true);
        }
        ui.weak("Project settings · .sill/inspections.json");
    }
}
impl Workspace {
    pub(in crate::workspace) fn inspection_settings_ui(&mut self, ui: &mut egui::Ui) {
        let tools = &mut self.developer_tools;
        tools.profiles.ui(ui, &self.project.root, &tools.findings);
    }
}

#[test]
fn profiles_protect_external_edits_and_load_levels() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut value, previous) = update(dir.path(), None)?;
    value
        .profiles
        .get_mut("Default")
        .unwrap()
        .levels
        .insert("ESLint".into(), Level::Warning);
    let (_, previous) = update(dir.path(), Some((value, previous)))?;
    let (value, _) = update(dir.path(), None)?;
    assert_eq!(value.profiles["Default"].levels["ESLint"], Level::Warning);
    let file = dir.path().join(".sill/inspections.json");
    fs::write(&file, b"broken")?;
    assert!(update(dir.path(), Some((value, previous))).is_err());
    assert_eq!(fs::read(file)?, b"broken");
    Ok(())
}

#[test]
fn reuses_filtered_findings_until_the_profile_or_report_changes() {
    let mut settings = Settings {
        by_rule: true,
        filter: "unused".into(),
        ..Default::default()
    };
    settings
        .saved
        .profiles
        .insert(String::new(), Profile::default());
    let git = crate::git::GitPanel::new(PathBuf::from("fixture"));
    let items = (0..2000)
        .map(|id| Finding {
            path: format!("src/module{id}.rs").into(),
            rule: format!("unused_{}", id % 10),
            message: "Unused binding".into(),
            severity: "Warning",
            tool: "Cargo",
            range: Default::default(),
        })
        .collect::<Vec<_>>();
    let start = std::time::Instant::now();
    let first = settings.visible(&items, &git);
    let elapsed = start.elapsed();
    assert_eq!(first.len(), items.len());
    let start = std::time::Instant::now();
    for _ in 0..100 {
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &settings.visible(&items, &git)
        ));
    }
    eprintln!(
        "2,000 findings, initial filter and sort {elapsed:?}, 100 cached lookups {:?}",
        start.elapsed()
    );
    settings.suppress(&items[30]);
    let filtered = settings.visible(&items, &git);
    assert_eq!(filtered.len(), 1999);
    assert!(!filtered.iter().any(|(index, _)| *index == 30));
    settings.invalidate();
    assert!(settings.visible(&[], &git).is_empty());
}
