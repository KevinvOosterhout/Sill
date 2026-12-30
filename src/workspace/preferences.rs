use super::{Workspace, appearance_settings, view_appearance};
use crate::theme::{self, dialog};
use eframe::egui::{self, Align, Layout};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Appearance,
    Interface,
    Font,
    Tabs,
    Formatting,
    Keymap,
    Project,
    NewProjects,
    Health,
    Notifications,
    Inspections,
    Trust,
    Profiles,
}

impl Page {
    const ALL: [Self; 13] = [
        Self::Appearance,
        Self::Interface,
        Self::Font,
        Self::Tabs,
        Self::Formatting,
        Self::Keymap,
        Self::Project,
        Self::NewProjects,
        Self::Health,
        Self::Notifications,
        Self::Inspections,
        Self::Profiles,
        Self::Trust,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Interface => "Interface",
            Self::Font => "Editor Font",
            Self::Tabs => "Editor Display",
            Self::Formatting => "File Formatting",
            Self::Keymap => "Keymap",
            Self::Project => "Project",
            Self::NewProjects => "New Projects",
            Self::Notifications => "Notification History",
            Self::Health => "Project Health",
            Self::Inspections => "Inspections",
            Self::Trust => "Project Trust",
            Self::Profiles => "Settings Profiles",
        }
    }
}

pub(super) struct Preferences {
    page: Page,
    pub(super) profiles: super::profiles::Profiles,
    query: String,
    health: Option<std::sync::mpsc::Receiver<Vec<(String, String)>>>,
    checks: Vec<(String, String)>,
    exclusions: String,
    transfer: String,
    transfer_error: Option<String>,
    tabs: (bool, bool),
    zoom: f32,
    previous_zoom: f32,
}

impl Workspace {
    pub(super) fn open_preferences(&mut self, page: Page, ctx: &egui::Context) {
        self.preferences = Some(Preferences {
            page,
            profiles: Default::default(),
            query: String::new(),
            health: None,
            checks: vec![],
            transfer: String::new(),
            transfer_error: None,
            exclusions: self
                .search
                .excluded_dirs
                .iter()
                .map(|p| p.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\n"),
            tabs: self.editor.tab_preferences(),
            zoom: ctx.zoom_factor(),
            previous_zoom: ctx.zoom_factor(),
        });
        ctx.memory_mut(egui::Memory::stop_text_input);
        ctx.request_repaint();
    }

    pub(super) fn preferences_ui(&mut self, ctx: &egui::Context) {
        let Some(mut preferences) = self.preferences.take() else {
            return;
        };
        preferences.profiles.poll();
        let response = dialog::show(ctx, egui::Id::new("workspace-preferences"), 760.0, |ui| {
            let close = dialog::header(ui, "Preferences");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut preferences.query)
                        .id_salt("settings-filter")
                        .hint_text("Search settings")
                        .desired_width(f32::INFINITY),
                )
                .changed()
                && let Some(page) = preferences.matches().next()
            {
                preferences.page = page;
            }
            if preferences.matches().next().is_none() {
                ui.horizontal(|ui| {
                    ui.weak("No matching settings.");
                    if ui.button("Clear search").clicked() {
                        preferences.query.clear();
                    }
                });
                return close;
            }
            ui.separator();
            let height = dialog::remaining_height(ui, 8.0).clamp(110.0, 480.0);
            if ui.available_width() < 520.0 {
                ui.horizontal_wrapped(|ui| preferences.navigation(ui, false));
                ui.separator();
                self.preference_page(ui, &mut preferences, (height - 82.0).max(85.0));
            } else {
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(144.0, height),
                        Layout::top_down(Align::Min).with_cross_justify(true),
                        |ui| preferences.navigation(ui, true),
                    );
                    ui.separator();
                    self.preference_page(ui, &mut preferences, height);
                });
            }
            close
        });
        let saving = self.file_menu_working() || preferences.profiles.busy();
        if !saving && (response.inner || response.should_close()) {
            self.theme_settings.close();
            self.editor_font.close(ctx);
            self.clear_file_preference_drafts();
            self.discard_formatting_settings_draft();
            self.editor.focus();
            ctx.request_repaint();
        } else {
            self.preferences = Some(preferences);
        }
    }

    fn preference_page(&mut self, ui: &mut egui::Ui, preferences: &mut Preferences, height: f32) {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(height);
            egui::ScrollArea::vertical()
                .id_salt(("preferences-page", preferences.page.label()))
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    dialog::heading(ui, preferences.page.label());
                    if matches!(
                        preferences.page,
                        Page::Appearance | Page::Interface | Page::Font | Page::Tabs
                    ) {
                        appearance_settings::status_ui(ui);
                    }
                    match preferences.page {
                        Page::Appearance => {
                            self.theme_settings.open();
                            if let Some(scheme) = self.theme_settings.settings_ui(ui, height - 44.0)
                            {
                                appearance_settings::edit(ui.ctx(), |prefs| prefs.theme = scheme);
                            }
                        }
                        Page::Interface => {
                            let zoom = ui.ctx().zoom_factor();
                            if preferences.zoom == preferences.previous_zoom {
                                preferences.zoom = zoom;
                            }
                            preferences.previous_zoom = zoom;
                            self.interface_preferences(ui, &mut preferences.zoom);
                            ui.collapsing("Import or export appearance settings", |ui| {
                                ui.weak("Share theme, font, zoom, editor display, and interface settings as JSON. Applying replaces these settings across windows.");
                                if ui.button("Copy appearance settings").clicked() {
                                    match serde_json::to_string_pretty(appearance_settings::preferences(ui.ctx()).as_ref()) {
                                        Ok(text) => { ui.ctx().copy_text(text); preferences.transfer_error = None; }
                                        Err(error) => preferences.transfer_error = Some(error.to_string()),
                                    }
                                }
                                ui.add(egui::TextEdit::multiline(&mut preferences.transfer).char_limit(65536)
                                    .hint_text("Paste exported settings here").desired_rows(3));
                                if ui.add_enabled(!preferences.transfer.trim().is_empty(), egui::Button::new("Apply imported appearance")).clicked() {
                                    match appearance_settings::parse_export(&preferences.transfer) {
                                        Ok(value) => {
                                            self.theme_settings.close();
                                            self.editor_font.close(ui.ctx());
                                            ui.ctx().set_zoom_factor(value.zoom);
                                            preferences.zoom = value.zoom;
                                            preferences.tabs = value.editor.tab_options();
                                            appearance_settings::edit(ui.ctx(), |prefs| *prefs = value);
                                            preferences.transfer.clear();
                                            preferences.transfer_error = None;
                                        }
                                        Err(error) => preferences.transfer_error = Some(error),
                                    }
                                }
                                if let Some(error) = &preferences.transfer_error { ui.colored_label(ui.visuals().error_fg_color, error); }
                            });
                        }
                        Page::Font => {
                            self.editor_font.open(self.editor.font_size());
                            if let Some(size) = self
                                .editor_font
                                .settings_ui(ui, self.theme_settings.palette())
                            {
                                self.editor.set_font_size(size);
                                appearance_settings::edit(ui.ctx(), |prefs| {
                                    prefs.editor = self.editor.display_preferences();
                                    prefs.editor_font = self.editor_font.preference();
                                });
                            }
                        }
                        Page::Tabs => {
                            if self.editor.decoration_preferences_ui(ui) {
                                self.save_editor_display(ui.ctx());
                            }
                            ui.separator();
                            let (visible, compact) = &mut preferences.tabs;
                            ui.checkbox(visible, "Show editor tabs");
                            ui.checkbox(compact, "Compact tabs");
                            dialog::footer(ui, |ui| {
                                if theme::primary_action(
                                    ui,
                                    preferences.tabs != self.editor.tab_preferences(),
                                    "Apply",
                                )
                                .clicked()
                                {
                                    self.editor.set_tab_preferences(
                                        preferences.tabs.0,
                                        preferences.tabs.1,
                                    );
                                    self.save_editor_display(ui.ctx());
                                }
                            });
                        }
                        Page::Trust => self.trust.settings(ui, &self.project.root),
                        Page::Profiles => {
                            if let Some(value) = preferences.profiles.ui(ui,&mut self.keymap) {
                                self.theme_settings.close();
                                self.editor_font.close(ui.ctx());
                                ui.ctx().set_zoom_factor(value.zoom);
                                preferences.zoom=value.zoom;
                                preferences.tabs=value.editor.tab_options();
                                appearance_settings::edit(ui.ctx(),|prefs|*prefs=value);
                            }
                        }
                        Page::Notifications => self.notifications.ui(ui),
                        Page::Health => self.health_ui(ui, preferences),
                        Page::Inspections => self.inspection_settings_ui(ui),
                        Page::Formatting => self.formatting_settings_ui(ui),
                        Page::Keymap => self.keymap.settings_ui(ui, &Self::command_specs()),
                        Page::Project => {
                            ui.weak(&self.project.name);
                            self.project_preferences_ui(ui, false);
                        }
                        Page::NewProjects => self.project_preferences_ui(ui, true),
                    }
                });
        });
    }

    fn interface_preferences(&mut self, ui: &mut egui::Ui, zoom: &mut f32) {
        let ctx = ui.ctx().clone();
        if ui
            .checkbox(&mut self.high_contrast, "High contrast")
            .changed()
        {
            appearance_settings::edit(&ctx, |prefs| prefs.high_contrast = self.high_contrast);
        }
        let interface = &mut self.view_appearance.interface;
        let before = interface.clone();
        interface.controls(ui);
        if *interface != before {
            appearance_settings::edit(&ctx, |prefs| prefs.interface = interface.clone());
        }
        {
            let action = view_appearance::Action::Assistant;
            let label = "Presentation assistant";
            let mut checked = self.view_appearance_checked(action);
            if ui.checkbox(&mut checked, label).changed() {
                self.run_view_appearance(action, &ctx);
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::Slider::new(zoom, 0.75..=1.6)
                    .fixed_decimals(2)
                    .suffix("×")
                    .text("IDE zoom"),
            );
            if theme::primary_action(ui, (*zoom - ctx.zoom_factor()).abs() >= 0.005, "Apply Zoom")
                .clicked()
            {
                ctx.set_zoom_factor(*zoom);
                appearance_settings::edit(&ctx, |prefs| prefs.zoom = *zoom);
            }
        });
        ui.collapsing("Status bar widgets", |ui| {
            for &(label, action) in view_appearance::Action::ITEMS {
                if let Some(label) = label.strip_prefix("Status Widget: ") {
                    let mut checked = self.view_appearance_checked(action);
                    if ui.checkbox(&mut checked, label).changed() {
                        self.run_view_appearance(action, &ctx);
                    }
                }
            }
        });
    }
}

impl Preferences {
    pub(super) fn sync_tabs(&mut self, previous: (bool, bool), current: (bool, bool)) {
        if self.tabs == previous {
            self.tabs = current;
        }
    }

    fn matches(&self) -> impl Iterator<Item = Page> + use<> {
        let q = self.query.to_lowercase();
        Page::ALL.into_iter().filter(move |page| {
            let keywords = match page {
                Page::Appearance => "theme colors panels dialogs toolbar buttons fields hover borders graphite vibrant presets background selection accent gutter syntax strings keywords",
                Page::Interface => "zoom compact density extra compact comfortable interface font size toolbar branch controls search status contrast import export appearance assistant",
                Page::Font => "size family",
                Page::Tabs => "wrap tabs editor sticky scrolling block headers whitespace line numbers gutter icons indent guides breadcrumbs scroll speed inline diagnostics errors warnings rainbow brackets rainbowbrackets color matching bracket pairs scope git author commit blame current line",
                Page::Formatting => "prettier eslint oxlint ruff rustfmt oxfmt black save",
                Page::Keymap => "shortcuts keys",
                Page::Project => "configuration",
                Page::Profiles => "import export settings appearance keyboard shortcuts defaults",
                Page::Trust => "restricted mode trusted folders tools projects",
                Page::NewProjects => "templates default",
                Page::Notifications => "errors messages status run tasks git",
                Page::Health => "pause resume performance diagnostics tools restart server index git python node nuxt search exclusions cache",
                Page::Inspections => "profiles severity problems analysis",
            };
            let label = page.label().to_lowercase();
            q.split_whitespace().all(|word| label.contains(word) || keywords.contains(word))
        })
    }

    fn navigation(&mut self, ui: &mut egui::Ui, vertical: bool) {
        for page in self.matches() {
            if ui
                .add(
                    egui::Button::selectable(page == self.page, page.label())
                        .min_size(egui::vec2(if vertical { 144.0 } else { 0.0 }, 26.0)),
                )
                .clicked()
            {
                self.page = page;
            }
        }
    }
}

impl Workspace {
    fn health_ui(&mut self, ui: &mut egui::Ui, prefs: &mut Preferences) {
        ui.strong(&self.project.name);
        if let Some(message) = &self.project.config_error {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        ui.label(format!(
            "Git · {}",
            self.git.branch().unwrap_or("No branch detected")
        ));
        ui.horizontal_wrapped(|ui| {
            ui.label(self.search.index_status());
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
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(self.intelligence.menu_status(&self.editor));
            if ui.button("Restart language servers").clicked() {
                self.intelligence.restart_servers();
            }
        });
        ui.collapsing("Search exclusions", |ui| {
            ui.weak("One project-relative folder per line. Applies to Quick Open and Search Everywhere.");
            ui.add(egui::TextEdit::multiline(&mut prefs.exclusions)
                .desired_rows(3)
                .char_limit(4096));
            let dirs = prefs.exclusions.lines().map(str::trim)
                .filter(|line| !line.is_empty())
                .map(std::path::PathBuf::from)
                .collect::<Vec<_>>();
            if dirs.len() > 128 || dirs.iter().any(|path| path.components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))) {
                ui.label("Use up to 128 relative paths without parent components.");
            } else if ui.add_enabled(
                dirs != self.search.excluded_dirs && !self.navigation_tools.restoring(),
                egui::Button::new("Apply exclusions"),
            ).clicked() {
                self.search.excluded_dirs = dirs;
                self.search.invalidate_project_index();
                self.save_navigation_state();
            }
        });
        if ui.button("Refresh tool paths").clicked() {
            prefs.checks.clear();
        }
        if prefs.health.is_none() && prefs.checks.is_empty() {
            let (send, recv) = std::sync::mpsc::channel();
            prefs.health = Some(recv);
            let root = self.project.root.clone();
            let python = self.project.python.interpreter(&root);
            std::thread::spawn(move || {
                let mut checks = vec![];
                let mut paths = vec![root.join("node_modules/.bin")];
                if let Some(python) = python {
                    if let Some(dir) = python.parent() {
                        paths.push(dir.to_owned());
                    }
                    checks.push(("Python".to_owned(), python.display().to_string()));
                }
                paths.extend(std::env::split_paths(
                    &std::env::var_os("PATH").unwrap_or_default(),
                ));
                #[cfg(target_os = "macos")]
                if let Some(extra) = crate::runner::macos_tool_path() {
                    paths.extend(std::env::split_paths(&extra));
                }
                for tool in [
                    "git",
                    "cargo",
                    "rustc",
                    "rustfmt",
                    "node",
                    "npm",
                    "typescript-language-server",
                    "vue-language-server",
                    "eslint",
                    "pyright",
                    "ruff",
                    "pytest",
                ] {
                    let path = paths
                        .iter()
                        .map(|dir| dir.join(tool))
                        .find(|file| file.is_file());
                    checks.push((
                        tool.into(),
                        path.map_or_else(
                            || "Not found on search path".into(),
                            |path| path.display().to_string(),
                        ),
                    ));
                }
                if ["nuxt.config.ts", "nuxt.config.js"]
                    .iter()
                    .any(|file| root.join(file).is_file())
                {
                    checks.push((
                        "Nuxt types".into(),
                        if root.join(".nuxt/tsconfig.json").is_file()
                            || root.join(".nuxt/tsconfig.app.json").is_file()
                        {
                            "Generated".into()
                        } else {
                            "Missing · run nuxt prepare in the project terminal".into()
                        },
                    ));
                }
                let _ = send.send(checks);
            });
        }
        if let Some(pending) = &prefs.health {
            match pending.try_recv() {
                Ok(checks) => {
                    prefs.checks = checks;
                    prefs.health = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    prefs.health = None;
                    prefs.checks.push((
                        "Error".into(),
                        "Tool scan stopped. Refresh to retry.".into(),
                    ));
                }
                Err(_) => {
                    ui.spinner();
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(80));
                }
            }
        }
        ui.weak("Executable paths · managed language servers may be installed separately");
        for (name, path) in &prefs.checks {
            ui.horizontal_wrapped(|ui| {
                ui.strong(name);
                ui.label(path);
            });
        }
    }
}
