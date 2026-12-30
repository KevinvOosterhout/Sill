use super::Workspace;
use crate::theme::{self, dialog};
use eframe::egui;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

mod protocol;

#[derive(Clone, Copy)]
pub(super) enum Action {
    List,
}

impl Action {
    pub(super) const ITEMS: &'static [(&'static str, Self)] = &[("Show MCP Tools", Self::List)];
}

#[derive(Default)]
pub(super) struct State {
    dialog: Option<Dialog>,
}

pub(super) fn configured_server_count(root: &std::path::Path) -> Option<usize> {
    protocol::load_config(root)
        .ok()
        .map(|servers| servers.len())
}

struct Pending<T> {
    receive: Receiver<Result<T, String>>,
    cancelled: Arc<AtomicBool>,
}

impl<T> Pending<T> {
    fn start(
        ctx: &egui::Context,
        work: impl FnOnce(&AtomicBool) -> Result<T, String> + Send + 'static,
    ) -> Result<Self, String>
    where
        T: Send + 'static,
    {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("sill-mcp-menu".into())
            .spawn(move || {
                let _ = send.send(work(&flag));
                ctx.request_repaint_of(viewport);
            })
            .map_err(|error| error.to_string())?;
        Ok(Self { receive, cancelled })
    }

    fn result(&self) -> Option<Result<T, String>> {
        match self.receive.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => {
                Some(Err("The MCP tool listing worker stopped.".into()))
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Dialog {
    load: Option<Pending<BTreeMap<String, protocol::Entry>>>,
    servers: BTreeMap<String, protocol::Entry>,
    selected: Option<String>,
    request: Option<Pending<Vec<protocol::Tool>>>,
    tools: Option<Vec<protocol::Tool>>,
    filter: String,
    error: Option<String>,
}

impl Dialog {
    fn load(root: PathBuf, ctx: &egui::Context) -> Self {
        let mut dialog = Self {
            load: None,
            servers: BTreeMap::new(),
            selected: None,
            request: None,
            tools: None,
            filter: String::new(),
            error: None,
        };
        match Pending::start(ctx, move |_| protocol::load_config(&root)) {
            Ok(pending) => dialog.load = Some(pending),
            Err(error) => dialog.error = Some(error),
        }
        dialog
    }

    fn poll(&mut self) {
        if let Some(result) = self.load.as_ref().and_then(Pending::result) {
            self.load = None;
            match result {
                Ok(servers) => {
                    self.selected = servers
                        .iter()
                        .find(|(_, entry)| matches!(entry, protocol::Entry::Stdio(_)))
                        .or_else(|| servers.first_key_value())
                        .map(|(name, _)| name.clone());
                    self.servers = servers;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(result) = self.request.as_ref().and_then(Pending::result) {
            self.request = None;
            match result {
                Ok(tools) => self.tools = Some(tools),
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn ui(&mut self, root: &std::path::Path, ctx: &egui::Context) -> bool {
        self.poll();
        let mut close = false;
        let response = dialog::show(ctx, egui::Id::new("workspace-mcp-tools"), 640.0, |ui| {
            close = dialog::header(ui, "MCP Tools");
            if self.load.is_some() {
                ui.spinner();
                ui.label("Reading .mcp.json…");
                return;
            }

            if self.servers.is_empty() && self.error.is_none() {
                ui.label("Add a local stdio server under mcpServers in this project’s .mcp.json.");
            }

            let before = self.selected.clone();
            if !self.servers.is_empty() {
                egui::ComboBox::from_id_salt("mcp server")
                    .selected_text(self.selected.as_deref().unwrap_or("Choose a server"))
                    .show_ui(ui, |ui| {
                        for name in self.servers.keys() {
                            ui.selectable_value(&mut self.selected, Some(name.clone()), name);
                        }
                    });
            }
            if self.selected != before {
                self.request = None;
                self.tools = None;
                self.error = None;
                self.filter.clear();
            }

            let entry = self
                .selected
                .as_ref()
                .and_then(|name| self.servers.get(name));
            match entry {
                Some(protocol::Entry::Stdio(server)) => {
                    ui.label(format!("Program: {}", server.command));
                    ui.label(format!("Working directory: {}", root.display()));
                    ui.weak(
                        "List Tools starts the configured program and reads its tool descriptions.",
                    );
                    if theme::primary_action(ui, self.request.is_none(), "List Tools").clicked() {
                        let server = server.clone();
                        let root = root.to_path_buf();
                        self.tools = None;
                        self.error = None;
                        match Pending::start(ctx, move |cancelled| {
                            protocol::list_tools(&root, &server, cancelled)
                        }) {
                            Ok(pending) => self.request = Some(pending),
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
                Some(protocol::Entry::Other(reason)) => {
                    ui.weak(reason);
                }
                None => (),
            }
            if self.request.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Listing tools…");
                    if ui.button("Cancel").clicked() {
                        self.request = None;
                    }
                });
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if let Some(tools) = &self.tools {
                ui.label(format!("{} tools", tools.len()));
                ui.add(
                    theme::text_field(&mut self.filter)
                        .desired_width(f32::INFINITY)
                        .hint_text("Filter tools")
                        .char_limit(128),
                );
                let needle = self.filter.to_lowercase();
                let height = (ctx.content_rect().height() - 230.0).clamp(100.0, 360.0);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        for tool in tools {
                            if !tool.name.to_lowercase().contains(&needle)
                                && !tool.description.to_lowercase().contains(&needle)
                            {
                                continue;
                            }
                            ui.strong(&tool.name);
                            if !tool.description.is_empty() {
                                ui.label(&tool.description);
                            }
                            if !tool.parameters.is_empty() {
                                ui.weak(tool.parameters.join(", "));
                            }
                            ui.separator();
                        }
                    });
            }
        });
        close || response.should_close()
    }
}

impl Workspace {
    pub(super) fn mcp_menu_enabled(&self, _action: Action) -> bool {
        true
    }

    pub(super) fn run_mcp_menu(&mut self, _action: Action, ctx: &egui::Context) {
        self.mcp_menu.dialog = Some(Dialog::load(self.project.root.clone(), ctx));
        ctx.request_repaint();
    }

    pub(super) fn mcp_menu_open(&self) -> bool {
        self.mcp_menu.dialog.is_some()
    }

    pub(super) fn mcp_menu_ui(&mut self, ctx: &egui::Context) {
        if let Some(menu) = &mut self.mcp_menu.dialog
            && menu.ui(&self.project.root, ctx)
        {
            self.mcp_menu.dialog = None;
            self.editor.focus();
        }
    }
}
