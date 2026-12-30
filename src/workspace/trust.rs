use super::{
    Workspace,
    appearance_settings::{background, receive, storage_directory},
    shortcut_pressed,
};
use crate::{
    artwork::ArtworkCache,
    editor::{EditorAction, TestGutter},
    file_browser::FileBrowserAction,
    search::{Choice, Scope},
};
use eframe::egui;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

type Roots = BTreeMap<PathBuf, Grants>;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Grants {
    pub servers: bool,
    pub installs: bool,
    pub tasks: bool,
    pub deployment: bool,
}
impl Default for Grants {
    fn default() -> Self {
        Self {
            servers: true,
            installs: true,
            tasks: true,
            deployment: true,
        }
    }
}
impl Grants {
    fn ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.servers, "Language servers");
            ui.checkbox(&mut self.installs, "Auto-install servers");
            ui.checkbox(&mut self.tasks, "Run, test and debug tasks");
            ui.checkbox(&mut self.deployment, "Deployment");
        });
        ui.weak("Trust also enables Git, terminals and other developer tools. Stay restricted for unfamiliar projects.");
    }
}

#[derive(Default)]
pub(super) struct Trust {
    pub(super) enabled: bool,
    pub grants: Grants,
    selected: Grants,
    loaded: bool,
    roots: Roots,
    pending: Option<Receiver<io::Result<Roots>>>,
    error: Option<String>,
    initial: bool,
    grant: bool,
}

fn path() -> io::Result<PathBuf> {
    Ok(storage_directory()
        .ok_or_else(|| io::Error::other("No local settings directory."))?
        .join("trusted-projects.json"))
}

fn read(path: &Path) -> io::Result<Roots> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Roots::new()),
        Err(e) => return Err(e),
        Ok(m) if !m.is_file() || m.len() > 262144 => {
            return Err(io::Error::other(
                "Expected a regular trust file under 256 KiB.",
            ));
        }
        Ok(_) => {}
    }
    let file = fs::File::open(path)?;
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Current(Roots),
        Legacy(Vec<PathBuf>),
    }
    Ok(match serde_json::from_reader(file.take(262145))? {
        Stored::Current(roots) => roots,
        Stored::Legacy(paths) => paths.into_iter().map(|p| (p, Grants::default())).collect(),
    })
}

fn save(path: &Path, old: &Roots, roots: &Roots) -> io::Result<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK
        .lock()
        .map_err(|_| io::Error::other("Reopen Sill to edit trust settings."))?;
    let directory = path.parent().unwrap();
    fs::create_dir_all(directory)?;
    let bytes = serde_json::to_vec_pretty(roots)?;
    if bytes.len() > 262144 {
        return Err(io::Error::other("The trust list exceeds 256 KiB."));
    }
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    if &read(path)? != old {
        return Err(io::Error::other(
            "Trusted folders changed. Reload the list and retry.",
        ));
    }
    temporary.persist(path)?;
    Ok(())
}

impl Trust {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn request(&mut self, ctx: &egui::Context, change: Option<(PathBuf, bool)>) {
        if self.busy() {
            return;
        }
        let old = self.roots.clone();
        let grants = self.selected;
        self.error = None;
        self.grant = change.as_ref().is_some_and(|(_, grant)| *grant);
        match background(ctx, move || {
            let path = path()?;
            if let Some((root, add)) = change {
                let mut next = old.clone();
                if add {
                    if root.canonicalize()? != root {
                        return Err(io::Error::other(
                            "The project moved. Reopen it before granting trust.",
                        ));
                    }
                    next.insert(root, grants);
                } else {
                    next.remove(&root);
                }
                save(&path, &old, &next)?;
                Ok(next)
            } else {
                read(&path)
            }
        }) {
            Ok(pending) => self.pending = Some(pending),
            Err(error) => {
                self.error = Some(error.to_string());
                self.loaded = true;
            }
        }
    }

    pub(super) fn settings(&mut self, ui: &mut egui::Ui, root: &Path) {
        ui.label(
            "Changes to remembered permissions and forgotten folders take effect on next open.",
        );
        ui.monospace(root.display().to_string());
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if self.busy() {
            ui.spinner();
            return;
        }
        if ui.button("Reload trusted folders").clicked() {
            self.request(ui.ctx(), None);
        }
        self.selected.ui(ui);
        if ui.button("Save permissions for this folder").clicked() {
            self.request(ui.ctx(), Some((root.to_owned(), true)));
        }
        let mut forget = None;
        for path in self.roots.keys() {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Forget").clicked() {
                    forget = Some(path.clone());
                }
                ui.label(path.display().to_string());
            });
        }
        if let Some(path) = forget {
            self.request(ui.ctx(), Some((path, false)));
        }
    }
}

impl Workspace {
    pub(super) fn poll_trust(&mut self, ctx: &egui::Context) {
        if !self.trust.loaded && !self.trust.busy() {
            self.trust.initial = !self.trust.enabled;
            self.trust.request(ctx, None);
        }
        if let Some(result) = self.trust.pending.as_ref().and_then(receive) {
            self.trust.pending = None;
            self.trust.loaded = true;
            match result {
                Ok(roots) => {
                    if (self.trust.initial || self.trust.grant)
                        && !self.trust.enabled
                        && let Some(grants) = roots.get(&self.project.root)
                    {
                        self.trust.selected = *grants;
                        self.enable_tools();
                    }
                    self.trust.roots = roots;
                }
                Err(error) => {
                    self.trust.error =
                        Some(format!("Couldn’t load or update trusted folders. {error}"))
                }
            }
            self.trust.initial = false;
        }
    }

    pub(super) fn tasks_allowed(&mut self) -> bool {
        if self.trust.enabled && self.trust.grants.tasks {
            return true;
        }
        self.error =
            Some("Tasks are disabled. Update Project Trust and reopen this folder.".into());
        false
    }

    fn enable_tools(&mut self) {
        self.trust.enabled = true;
        self.trust.grants = self.trust.selected;
        self.intelligence
            .set_permissions(self.trust.grants.servers, self.trust.grants.installs);
        self.search.restricted = false;
        if self.trust.grants.tasks {
            self.language_tools.reload_cargo(&self.project.root);
        }
        self.editor.focus();
    }

    pub(super) fn restricted_ui(
        &mut self,
        ctx: &egui::Context,
        artwork: &mut ArtworkCache,
    ) -> bool {
        use egui::{Key, Modifiers as M};
        let blocked = self.editor.viewing_large_file()
            || self.search.open
            || self.close_confirmation
            || self.editor.conflict_dialog_open()
            || self.editor.has_close_confirmation();
        if ctx.input(|i| i.viewport().close_requested())
            || !blocked && shortcut_pressed(ctx, M::COMMAND | M::SHIFT, Key::W)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.project_operation_pending() {
                self.error = Some("Wait for the file operation to finish.".into());
            } else if self.needs_close_confirmation() {
                self.close_confirmation = true;
            } else {
                self.close_after_state = true;
                self.begin_persisting_session();
                return self.finish_project_close(ctx);
            }
        }
        egui::TopBottomPanel::top("restricted").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if cfg!(target_os = "macos") {
                    ui.add_space(76.);
                }
                self.project_menu(ui, ctx, artwork);
                ui.strong("Restricted mode");
                if ui.button("Find in Files").clicked()
                    || !blocked && shortcut_pressed(ctx, M::COMMAND | M::SHIFT, Key::F)
                {
                    self.search.show(Scope::Text, false, None);
                }
                if ui.button("Save").clicked()
                    || !blocked && shortcut_pressed(ctx, M::COMMAND, Key::S)
                {
                    let result = self.save_with_tools(ctx, false);
                    self.record_error("Couldn’t save", result);
                }
                if ui.button("Save As…").clicked() {
                    self.editor.save_as(ctx);
                }
                if !blocked && shortcut_pressed(ctx, M::COMMAND | M::SHIFT, Key::S) {
                    let result = self.save_with_tools(ctx, true);
                    self.record_error("Couldn’t save", result);
                }
                if !blocked && shortcut_pressed(ctx, M::COMMAND, Key::F) {
                    let _ = self.editor.perform(EditorAction::Find, ctx);
                }
                if !blocked && shortcut_pressed(ctx, M::COMMAND, Key::P) {
                    self.tree.focus_search();
                }
                if !blocked && shortcut_pressed(ctx, M::COMMAND, Key::O) {
                    crate::app::show_projects(ctx);
                }
                if !blocked && shortcut_pressed(ctx, M::COMMAND, Key::W) {
                    self.editor.close_active_tab();
                }
                self.editor.save_status(ui);
            });
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!self.trust.busy(), |ui| self.trust.selected.ui(ui));
                if self.trust.busy() {
                    ui.spinner();
                } else {
                    if ui.button("Trust once").clicked() {
                        self.enable_tools();
                        ctx.request_repaint();
                    }
                    if ui.button("Always trust this folder").clicked() {
                        self.trust
                            .request(ctx, Some((self.project.root.clone(), true)));
                    }
                }
            });
            ui.monospace(self.project.root.display().to_string());
            if let Some(error) = self.trust.error.clone() {
                ui.colored_label(ui.visuals().error_fg_color, error);
                if ui.button("Retry").clicked() {
                    self.trust.request(ctx, None);
                }
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        egui::SidePanel::left("restricted-files")
            .default_width(228.)
            .show(ctx, |ui| {
                match self
                    .tree
                    .ui(ui, &self.project, self.editor.active_path(), |_| None)
                {
                    Some(FileBrowserAction::Open(path)) => {
                        let result = self.editor.open(&path);
                        self.record_error("Couldn’t open file", result);
                    }
                    Some(FileBrowserAction::OpenInRightSplit(path)) => {
                        let result = self.editor.open_right(&path, None);
                        self.record_error("Couldn’t open split", result);
                    }
                    Some(_) => self.error = Some("Trust the project to use this action.".into()),
                    None => (),
                }
            });
        let find = egui::CentralPanel::default()
            .show(ctx, |ui| {
                self.editor
                    .ui(ui, &self.project.root, &[], &[], TestGutter::default())
            })
            .inner;
        if find {
            self.tree.focus_search();
        }
        if self.editor.take_context_action().is_some() {
            self.error = Some("Trust the project to use this action.".into());
        }
        if self.search.open {
            let choice = self.search.ui::<()>(
                ctx,
                &self.project.root,
                self.tree.show_hidden(),
                self.tree.file_visibility(&self.project.root, ctx),
                &mut self.editor,
                &[],
            );
            match choice {
                Some(Choice::Open(path, span)) => self.open_search_result(&path, span),
                Some(Choice::OpenRight(path, span)) => {
                    let result = self.editor.open_right(&path, span);
                    self.record_error("Couldn’t open split", result);
                }
                Some(Choice::Reveal(path)) => self.tree.reveal(&self.project.root, &path),
                _ => (),
            }
        }
        self.history_dialog(ctx);
        self.track_history(ctx);
        if self.close_dialog(ctx) {
            self.close_after_state = true;
            self.begin_persisting_session();
            return self.session_persisted(ctx);
        }
        false
    }
}

#[test]
fn trust_is_exact_and_stale_changes_are_rejected() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("trust.json");
    let empty = read(&path)?;
    let roots = Roots::from([(
        dir.path().to_owned(),
        Grants {
            installs: false,
            ..Default::default()
        },
    )]);
    save(&path, &empty, &roots)?;
    assert!(!read(&path)?.contains_key(&dir.path().join("nested")));
    assert!(save(&path, &empty, &empty).is_err());
    save(&path, &roots, &empty)?;
    assert!(read(&path)?.is_empty());
    Ok(())
}
