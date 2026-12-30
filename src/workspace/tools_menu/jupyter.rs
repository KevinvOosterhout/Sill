use super::run_filter;
use crate::{
    theme::{self, dialog},
    workspace::Workspace,
};
use eframe::egui;
use std::{
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

mod profile;
mod server;

use server::{Connection, Directory, Entry, Kind};

const MAX_CONNECTIONS: usize = 32;

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    AddConnection,
    Connect,
    OpenCProfile,
}

#[derive(Default)]
pub(super) struct State {
    connections: Vec<Connection>,
    selected: usize,
    dialog: Option<Dialog>,
}

enum Dialog {
    Edit(Edit),
    Browser(Browser),
    Profile(profile::Profile),
}

impl Workspace {
    pub(in crate::workspace) fn jupyter_tools_enabled(&self, _action: Action) -> bool {
        true
    }

    pub(in crate::workspace) fn jupyter_tools_open(&self) -> bool {
        self.tools_menu.jupyter.dialog.is_some()
    }

    pub(in crate::workspace) fn run_jupyter_tools(&mut self, action: Action, ctx: &egui::Context) {
        let state = &mut self.tools_menu.jupyter;
        state.dialog = Some(match action {
            Action::AddConnection => Dialog::Edit(Edit::default()),
            Action::Connect if state.connections.is_empty() => Dialog::Edit(Edit::default()),
            Action::Connect => Dialog::Browser(Browser::new(state.selected)),
            Action::OpenCProfile => {
                let file = self
                    .tree
                    .selected_path()
                    .filter(|path| is_profile(path))
                    .or_else(|| self.editor.active_path().filter(|path| is_profile(path)))
                    .map(|path| {
                        path.strip_prefix(&self.project.root)
                            .unwrap_or(path)
                            .to_string_lossy()
                            .into_owned()
                    })
                    .unwrap_or_default();
                Dialog::Profile(profile::Profile::new(file))
            }
        });
        ctx.request_repaint();
    }

    pub(in crate::workspace) fn jupyter_tools_ui(&mut self, ctx: &egui::Context) {
        let state = &mut self.tools_menu.jupyter;
        let mut panel = match state.dialog.take() {
            Some(panel) => panel,
            None => return,
        };
        let effect = match &mut panel {
            Dialog::Edit(edit) => match edit.ui(ctx, &mut state.connections) {
                Some(index) => {
                    state.selected = index;
                    panel = Dialog::Browser(Browser::new(index));
                    Effect::Keep
                }
                None if edit.closed => Effect::Close,
                None => Effect::Keep,
            },
            Dialog::Browser(browser) => {
                let response = browser.ui(ctx, &self.project.root, &state.connections);
                state.selected = browser.connection;
                match response {
                    BrowserResponse::Keep => Effect::Keep,
                    BrowserResponse::Close => Effect::Close,
                    BrowserResponse::Add => {
                        panel = Dialog::Edit(Edit::default());
                        Effect::Keep
                    }
                    BrowserResponse::Edit(index) => {
                        panel = Dialog::Edit(Edit::existing(index, &state.connections[index]));
                        Effect::Keep
                    }
                    BrowserResponse::Remove(index) => {
                        state.connections.remove(index);
                        state.selected = index.min(state.connections.len().saturating_sub(1));
                        panel = Dialog::Browser(Browser::new(state.selected));
                        Effect::Keep
                    }
                    BrowserResponse::Imported(path) => Effect::OpenNotebook(path),
                }
            }
            Dialog::Profile(profile) => {
                match profile.ui(ctx, &self.project.root, self.project.python.selected()) {
                    profile::Response::Keep => Effect::Keep,
                    profile::Response::Close => Effect::Close,
                    profile::Response::Source(path, span) => Effect::OpenSource(path, span),
                }
            }
        };
        if let Effect::Keep = effect {
            state.dialog = Some(panel);
            return;
        }
        match effect {
            Effect::Keep => unreachable!(),
            Effect::OpenNotebook(path) => {
                let result = self.editor.open(&path);
                if self
                    .record_error("Couldn’t open the imported notebook", result)
                    .is_some()
                {
                    self.tree.refresh();
                    self.tree.reveal(&self.project.root, &path);
                    self.developer_action(crate::workspace::dev_tools::Action::Notebook);
                }
            }
            Effect::OpenSource(path, span) => {
                let result = self.editor.jump_to(&path, span);
                self.record_error("Couldn’t open the profiled function", result);
            }
            Effect::Close => {}
        }
        self.editor.focus();
        ctx.request_repaint();
    }
}

enum Effect {
    Keep,
    Close,
    OpenNotebook(PathBuf),
    OpenSource(PathBuf, crate::lsp::Span),
}

fn is_profile(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| matches!(extension.to_str(), Some("prof" | "pstats" | "cprofile")))
}

#[derive(Default)]
struct Edit {
    existing: Option<usize>,
    name: String,
    address: String,
    token: String,
    error: Option<String>,
    closed: bool,
}

impl Edit {
    fn existing(index: usize, connection: &Connection) -> Self {
        let mut form = Self {
            existing: Some(index),
            ..Self::default()
        };
        connection.set_draft(&mut form.name, &mut form.address, &mut form.token);
        form
    }

    fn ui(&mut self, ctx: &egui::Context, connections: &mut Vec<Connection>) -> Option<usize> {
        let response = dialog::show(
            ctx,
            egui::Id::new("jupyter-tools-connection-edit"),
            510.0,
            |ui| {
                let close = dialog::header(
                    ui,
                    if self.existing.is_some() {
                        "Edit Jupyter Connection"
                    } else {
                        "Add Jupyter Connection"
                    },
                );
                let width = ui.available_width();
                ui.label("Connection Name");
                ui.add(
                    theme::text_field(&mut self.name)
                        .desired_width(width)
                        .char_limit(128)
                        .hint_text("Local Jupyter"),
                );
                ui.label("Server Base URL");
                ui.add(
                    egui::TextEdit::singleline(&mut CleanAddress {
                        address: &mut self.address,
                        token: &mut self.token,
                        error: &mut self.error,
                    })
                    .desired_width(width)
                    .char_limit(4096)
                    .hint_text("http://127.0.0.1:8888/"),
                );
                ui.label("Authentication Token");
                ui.add(
                    theme::text_field(&mut self.token)
                        .desired_width(width)
                        .char_limit(4096)
                        .password(true)
                        .hint_text("Optional"),
                );
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                let save = dialog::footer(ui, |ui| {
                    theme::primary_action(
                        ui,
                        !self.name.trim().is_empty() && !self.address.trim().is_empty(),
                        if self.existing.is_some() {
                            "Save Connection"
                        } else {
                            "Add Connection"
                        },
                    )
                    .clicked()
                });
                (close, save)
            },
        );
        let (close, save) = response.inner;
        self.closed = close || response.should_close();
        if self.closed || !save {
            return None;
        }
        let result =
            Connection::new(&self.name, &self.address, &self.token).and_then(|connection| {
                if connections.iter().enumerate().any(|(index, other)| {
                    Some(index) != self.existing
                        && other.name.eq_ignore_ascii_case(&connection.name)
                }) {
                    return Err("Choose a different connection name.".into());
                }
                if self.existing.is_none() && connections.len() >= MAX_CONNECTIONS {
                    return Err("Remove a connection before adding another server.".into());
                }
                Ok(connection)
            });
        match result {
            Ok(connection) => {
                if let Some(index) = self.existing {
                    connections[index] = connection;
                    Some(index)
                } else {
                    connections.push(connection);
                    Some(connections.len() - 1)
                }
            }
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }
}

struct CleanAddress<'a> {
    address: &'a mut String,
    token: &'a mut String,
    error: &'a mut Option<String>,
}

impl egui::TextBuffer for CleanAddress<'_> {
    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<CleanAddress<'static>>()
    }

    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.address
    }

    fn delete_char_range(&mut self, range: Range<usize>) {
        self.address.delete_char_range(range);
    }

    fn insert_text(&mut self, text: &str, char_index: usize) -> usize {
        if text.contains(['?', '#', '@']) {
            match server::parse_address(text) {
                Ok((address, token)) => {
                    if let Some(token) = token {
                        *self.token = token;
                    }
                    self.address.insert_text(address.as_str(), char_index)
                }
                Err(error) => {
                    *self.error = Some(error);
                    0
                }
            }
        } else {
            self.address.insert_text(text, char_index)
        }
    }
}

struct Browser {
    connection: usize,
    folder: Option<Directory>,
    filter: String,
    shown: Vec<usize>,
    import: Option<Import>,
    job: Option<JupyterJob<ServerOutcome>>,
    error: Option<String>,
}

enum ServerOutcome {
    Listed(Directory),
    Imported(PathBuf),
}

enum BrowserResponse {
    Keep,
    Close,
    Add,
    Edit(usize),
    Remove(usize),
    Imported(PathBuf),
}

struct Import {
    remote: Entry,
    destination: String,
}

impl Browser {
    fn new(connection: usize) -> Self {
        Self {
            connection,
            folder: None,
            filter: String::new(),
            shown: Vec::new(),
            import: None,
            job: None,
            error: None,
        }
    }

    fn ui(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        connections: &[Connection],
    ) -> BrowserResponse {
        if let Some(result) = self.job.as_ref().and_then(JupyterJob::poll) {
            self.job = None;
            match result {
                Ok(ServerOutcome::Listed(folder)) => {
                    if self
                        .folder
                        .as_ref()
                        .is_none_or(|current| current.path != folder.path)
                    {
                        self.filter.clear();
                    }
                    filter_entries(&folder, &self.filter, &mut self.shown);
                    self.folder = Some(folder);
                }
                Ok(ServerOutcome::Imported(path)) => return BrowserResponse::Imported(path),
                Err(error) => self.error = Some(error),
            }
        }
        let mut effect = BrowserResponse::Keep;
        let mut fetch = None;
        let mut import_file = None;
        let mut disconnect = false;
        let idle = self.job.is_none();
        let response = dialog::show(ctx, egui::Id::new("jupyter-tools-server"), 620.0, |ui| {
            let close = dialog::header(ui, "Connect to Jupyter Server");
            if connections.is_empty() {
                ui.label("Add a Jupyter connection to browse notebooks.");
                if ui.button("Add Connection").clicked() {
                    effect = BrowserResponse::Add;
                }
                return close;
            }
            let previous = self.connection;
            ui.add_enabled_ui(idle, |ui| {
                egui::ComboBox::from_id_salt("jupyter-tools-server-picker")
                    .selected_text(&connections[self.connection].name)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for (index, connection) in connections.iter().enumerate() {
                            ui.selectable_value(&mut self.connection, index, &connection.name);
                        }
                    });
            });
            if previous != self.connection {
                self.folder = None;
                self.import = None;
                self.filter.clear();
                self.shown.clear();
                self.error = None;
            }
            let connection = &connections[self.connection];
            ui.label(connection.address());
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(idle, theme::quiet_button("Add Connection"))
                    .clicked()
                {
                    effect = BrowserResponse::Add;
                }
                if ui
                    .add_enabled(idle, theme::quiet_button("Edit Connection"))
                    .clicked()
                {
                    effect = BrowserResponse::Edit(self.connection);
                }
                if ui
                    .add_enabled(idle, theme::quiet_button("Remove Connection"))
                    .clicked()
                {
                    effect = BrowserResponse::Remove(self.connection);
                }
                if ui
                    .add_enabled(idle, theme::quiet_button("Open in Browser"))
                    .clicked()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(connection.root_in_browser()));
                }
            });
            ui.separator();
            if let Some(folder) = &self.folder {
                ui.horizontal_wrapped(|ui| {
                    let path = if folder.path.is_empty() {
                        "/".into()
                    } else {
                        format!("/{}", folder.path)
                    };
                    ui.strong(path);
                    if ui
                        .add_enabled(idle && !folder.path.is_empty(), theme::quiet_button("Up"))
                        .clicked()
                    {
                        fetch = Some(
                            folder
                                .path
                                .rsplit_once('/')
                                .map_or("", |(parent, _)| parent)
                                .to_owned(),
                        );
                    }
                    if ui
                        .add_enabled(idle, theme::quiet_button("Refresh"))
                        .clicked()
                    {
                        fetch = Some(folder.path.clone());
                    }
                    if ui
                        .add_enabled(idle, theme::quiet_button("Disconnect"))
                        .clicked()
                    {
                        disconnect = true;
                    }
                });
                if let Some(import) = &mut self.import {
                    ui.label(format!("Import a copy of {}", import.remote.name));
                    ui.add_enabled(
                        idle,
                        theme::text_field(&mut import.destination)
                            .desired_width(ui.available_width())
                            .char_limit(4096)
                            .hint_text("Project-relative .ipynb path"),
                    );
                    if theme::primary_action(
                        ui,
                        idle && !import.destination.trim().is_empty(),
                        "Import Notebook",
                    )
                    .clicked()
                    {
                        import_file =
                            Some((import.remote.path.clone(), import.destination.clone()));
                    }
                    if ui
                        .add_enabled(idle, theme::quiet_button("Back to Folder"))
                        .clicked()
                    {
                        self.import = None;
                    }
                } else {
                    if ui
                        .add(
                            theme::text_field(&mut self.filter)
                                .desired_width(ui.available_width())
                                .hint_text("Filter notebooks and folders")
                                .char_limit(256),
                        )
                        .changed()
                    {
                        filter_entries(folder, &self.filter, &mut self.shown);
                    }
                    if folder.truncated {
                        ui.label("Showing up to 2,000 folders and notebooks.");
                    }
                    if self.shown.is_empty() {
                        ui.label("No matching notebooks or folders.");
                    }
                    let height = dialog::remaining_height(ui, 86.0).clamp(72.0, 340.0);
                    egui::ScrollArea::vertical()
                        .id_salt("jupyter-contents")
                        .max_height(height)
                        .show_rows(ui, theme::CONTROL_HEIGHT, self.shown.len(), |ui, range| {
                            for &index in &self.shown[range] {
                                let entry = &folder.entries[index];
                                ui.horizontal(|ui| match entry.kind {
                                    Kind::Directory => {
                                        if ui
                                            .add_enabled(
                                                idle,
                                                egui::Button::new(format!("{}/", entry.name))
                                                    .frame(false),
                                            )
                                            .clicked()
                                        {
                                            fetch = Some(entry.path.clone());
                                        }
                                    }
                                    Kind::Notebook => {
                                        let width = (ui.available_width() - 158.0).max(64.0);
                                        ui.add_sized(
                                            [width, theme::CONTROL_HEIGHT],
                                            egui::Label::new(&entry.name).truncate(),
                                        );
                                        if ui
                                            .add_enabled(idle, theme::quiet_button("Import Copy"))
                                            .clicked()
                                        {
                                            self.import = Some(Import {
                                                remote: entry.clone(),
                                                destination: entry.name.clone(),
                                            });
                                        }
                                        if ui
                                            .add_enabled(idle, theme::quiet_button("JupyterLab"))
                                            .clicked()
                                        {
                                            match connection.notebook_in_browser(&entry.path) {
                                                Ok(url) => {
                                                    ctx.open_url(egui::OpenUrl::new_tab(url))
                                                }
                                                Err(error) => self.error = Some(error),
                                            }
                                        }
                                    }
                                });
                            }
                        });
                }
            } else if theme::primary_action(ui, idle, "Connect").clicked() {
                fetch = Some(String::new());
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if !idle {
                ui.horizontal(|ui| {
                    ui.spinner();
                    if ui.button("Cancel Request").clicked() {
                        self.job = None;
                    }
                });
            }
            close
        });
        if response.inner || response.should_close() {
            return BrowserResponse::Close;
        }
        if disconnect {
            self.folder = None;
            self.import = None;
            self.filter.clear();
            self.shown.clear();
            self.error = None;
        } else if let Some(remote) = fetch {
            let root = root.to_owned();
            let connection = connections[self.connection].clone();
            self.launch(ctx, move |cancelled| {
                connection
                    .list(&root, &remote, cancelled)
                    .map(ServerOutcome::Listed)
            });
        }
        if !disconnect && let Some((remote, destination)) = import_file {
            let root = root.to_owned();
            let connection = connections[self.connection].clone();
            self.launch(ctx, move |cancelled| {
                connection
                    .import(&root, &remote, &destination, cancelled)
                    .map(ServerOutcome::Imported)
            });
        }
        effect
    }

    fn launch(
        &mut self,
        ctx: &egui::Context,
        action: impl FnOnce(&AtomicBool) -> Result<ServerOutcome, String> + Send + 'static,
    ) {
        self.error = None;
        match start_job(ctx, action) {
            Ok(job) => self.job = Some(job),
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

fn filter_entries(folder: &Directory, filter: &str, shown: &mut Vec<usize>) {
    shown.clear();
    let filter = filter.trim().to_lowercase();
    shown.extend(
        folder
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                (filter.is_empty() || entry.name.to_lowercase().contains(&filter)).then_some(index)
            }),
    );
}

struct JupyterJob<T> {
    result: Receiver<Result<T, String>>,
    cancelled: Arc<AtomicBool>,
}

impl<T> JupyterJob<T> {
    fn poll(&self) -> Option<Result<T, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(Err("The tool stopped unexpectedly.".into())),
            Err(TryRecvError::Empty) => None,
        }
    }
}

impl<T> Drop for JupyterJob<T> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn start_job<T: Send + 'static>(
    ctx: &egui::Context,
    action: impl FnOnce(&AtomicBool) -> Result<T, String> + Send + 'static,
) -> io::Result<JupyterJob<T>> {
    let (sender, result) = mpsc::sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_flag = Arc::clone(&cancelled);
    let ctx = ctx.clone();
    let viewport = ctx.viewport_id();
    std::thread::Builder::new()
        .name("sill-jupyter-tool".into())
        .spawn(move || {
            let _ = sender.send(action(&worker_flag));
            ctx.request_repaint_of(viewport);
        })?;
    Ok(JupyterJob { result, cancelled })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer;

    #[test]
    fn splits_pasted_server_secrets_before_the_address_is_displayed() {
        let mut address = String::new();
        let mut token = String::new();
        let mut error = None;
        let mut buffer = CleanAddress {
            address: &mut address,
            token: &mut token,
            error: &mut error,
        };
        buffer.insert_text("http://127.0.0.1:8888/tree?token=hidden", 0);
        assert_eq!(buffer.as_str(), "http://127.0.0.1:8888/");
        assert_eq!(token, "hidden");
        assert!(error.is_none());
    }
}
