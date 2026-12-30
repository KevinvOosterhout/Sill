use crate::theme;
use crate::{
    icons::{self, Icon},
    project::{Entry, FileVisibility, Project},
    tool_window::{list_row, row_text},
};
use eframe::egui::{self, Color32, RichText, Stroke, pos2, vec2};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};

const INDENT: f32 = 14.0;
const TREE_ROW_HEIGHT: f32 = 26.0;
const SEARCH_ROW_HEIGHT: f32 = 40.0;
const SEARCH_DIRS: usize = 8192;
const SEARCH_FILES: usize = 120_000;
const SEARCH_RESULTS: usize = 200;

type Listing = Result<Arc<[Entry]>, String>;

#[derive(Default)]
pub struct FileBrowser {
    listings: HashMap<PathBuf, Listing>,
    compact_dirs: bool,
    nest_files: bool,
    expanded: HashSet<PathBuf>,
    rows: Option<Vec<TreeRow>>,
    root_collapsed: bool,
    selected: Option<PathBuf>,
    last_clicked_row: Option<(egui::Id, f64)>,
    scroll_offset: f32,
    follow_open_file: bool,
    last_open_file: Option<PathBuf>,
    open_on_single_click: bool,
    show_hidden: bool,
    visibility: Arc<FileVisibility>,
    visibility_loaded: bool,
    visibility_update: Option<mpsc::Receiver<io::Result<FileVisibility>>>,
    visibility_error: Option<String>,
    query: String,
    search: Option<FileSearch>,
    search_focus_requested: bool,
    tree_focus_requested: bool,
    search_focused: bool,
    focused_row: Option<egui::Id>,
    reveal: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileBrowserAction {
    ReviewMove {
        source: PathBuf,
        folder: PathBuf,
    },
    Open(PathBuf),
    OpenInRightSplit(PathBuf),
    RevealInFileManager(PathBuf),
    OpenTerminal(PathBuf),
    Preview(PathBuf),
    LocalHistory(PathBuf),
    Create {
        parent: PathBuf,
        directory: bool,
    },
    Manage {
        path: PathBuf,
        operation: crate::project::EntryOperation,
    },
    Refresh,
}

struct DragEntry {
    root: PathBuf,
    source: PathBuf,
}

impl DragEntry {
    fn accepts(&self, root: &Path, folder: &Path) -> bool {
        root == self.root
            && folder.starts_with(root)
            && !folder.starts_with(&self.source)
            && self.source.parent() != Some(folder)
    }
}

enum MenuAction {
    Workspace(FileBrowserAction),
    ToggleDirectory(PathBuf),
    SetFolderVisibility { path: PathBuf, show: bool },
    Reveal(PathBuf),
    CollapseAll,
}

#[derive(Default)]
struct SearchInput {
    focused: bool,
    move_by: isize,
    open: bool,
    open_in_split: bool,
}

enum TreeRow {
    Entry {
        siblings: Arc<[Entry]>,
        compact_name: Option<String>,
        index: usize,
        depth: usize,
        expanded: bool,
    },
    Message {
        text: String,
        depth: usize,
        error: bool,
    },
}

impl FileBrowser {
    pub fn focus_search(&mut self) {
        self.search_focus_requested = true;
    }

    pub(crate) fn focus_tree(&mut self) {
        if self.query.trim().is_empty() {
            self.tree_focus_requested = true;
        } else {
            self.focus_search();
        }
    }

    pub(crate) fn has_focus(&self) -> bool {
        self.search_focused || self.focused_row.is_some()
    }

    pub(crate) fn row_has_focus(&self, focus: Option<egui::Id>) -> bool {
        focus.is_some() && self.focused_row == focus
    }

    pub(crate) fn indexing(&self) -> bool {
        !self.query.trim().is_empty() && self.search.as_ref().is_some_and(|search| search.running)
    }

    pub fn refresh(&mut self) {
        self.listings.clear();
        self.rows = None;
        self.search = None;
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn set_show_hidden(&mut self, show_hidden: bool) {
        if self.show_hidden != show_hidden {
            self.show_hidden = show_hidden;
            self.refresh();
        }
    }

    pub(crate) fn visibility_options(&mut self, ui: &mut egui::Ui, root: &Path) {
        let mut hidden = self.show_hidden();
        if ui
            .checkbox(&mut hidden, "Show hidden and generated")
            .changed()
        {
            self.set_show_hidden(hidden);
        }
        if let Some((path, show)) = self.selected_folder_visibility(root)
            && ui.button(folder_visibility_label(show)).clicked()
        {
            self.set_folder_visibility(root, path, show, ui.ctx());
            ui.close();
        }
    }

    pub(crate) fn reload_visibility(&mut self) {
        if self.visibility_update.is_none() {
            self.visibility_loaded = false;
        }
    }

    fn selected_folder_visibility(&self, root: &Path) -> Option<(PathBuf, bool)> {
        if !self.query.trim().is_empty() {
            return None;
        }
        let selected = self.selected.as_deref()?;
        let entry = self
            .rows
            .as_deref()?
            .iter()
            .find_map(|row| row.entry().filter(|entry| entry.path == selected))?;
        let visibility = self
            .can_edit_visibility()
            .then_some(self.visibility.as_ref());
        Self::folder_visibility(visibility, root, entry).map(|show| (entry.path.clone(), show))
    }

    fn can_edit_visibility(&self) -> bool {
        self.visibility_loaded && self.visibility_update.is_none()
    }

    fn folder_visibility(
        visibility: Option<&FileVisibility>,
        root: &Path,
        entry: &Entry,
    ) -> Option<bool> {
        visibility
            .filter(|_| entry.is_dir)?
            .toggle_for(root, &entry.path, &entry.name)
    }

    fn set_folder_visibility(
        &mut self,
        root: &Path,
        path: PathBuf,
        show: bool,
        ctx: &egui::Context,
    ) {
        let root = root.to_path_buf();
        self.start_visibility_update(ctx, move || FileVisibility::save(&root, &path, show));
    }

    fn start_visibility_update(
        &mut self,
        ctx: &egui::Context,
        update: impl FnOnce() -> io::Result<FileVisibility> + Send + 'static,
    ) {
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, receiver) = mpsc::channel();
        match thread::Builder::new()
            .name("sill-folder-visibility".into())
            .spawn(move || {
                if sender.send(update()).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            }) {
            Ok(_) => self.visibility_update = Some(receiver),
            Err(error) => self.visibility_error = Some(error.to_string()),
        }
    }

    pub(crate) fn file_visibility(
        &mut self,
        root: &Path,
        ctx: &egui::Context,
    ) -> Arc<FileVisibility> {
        self.poll_visibility(root, ctx);
        self.visibility.clone()
    }

    fn poll_visibility(&mut self, root: &Path, ctx: &egui::Context) {
        if !self.visibility_loaded {
            self.visibility_loaded = true;
            let root = root.to_path_buf();
            self.start_visibility_update(ctx, move || FileVisibility::load(&root));
        }
        if let Some(receiver) = &self.visibility_update {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(io::Error::other(
                    "The folder visibility worker stopped.",
                ))),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.visibility_update = None;
                match result {
                    Ok(visibility) => {
                        if *self.visibility != visibility {
                            self.visibility = Arc::new(visibility);
                            self.refresh();
                        }
                        self.visibility_error = None;
                    }
                    Err(error) => self.visibility_error = Some(error.to_string()),
                }
            }
        }
    }

    fn visibility_notice(&mut self, ui: &mut egui::Ui) {
        if let Some(error) = &self.visibility_error {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Folder visibility: {error}"),
            );
            if ui
                .add_enabled(
                    self.visibility_update.is_none(),
                    egui::Button::new("Reload Folder Visibility"),
                )
                .clicked()
            {
                self.reload_visibility();
                ui.ctx().request_repaint();
            }
        }
    }

    pub fn collapse_all(&mut self) {
        self.root_collapsed = false;
        self.expanded.clear();
        self.rows = None;
        self.reveal = None;
    }

    pub fn reveal(&mut self, root: &Path, path: &Path) {
        if path == root || !path.starts_with(root) {
            return;
        }
        self.root_collapsed = false;
        self.expanded.extend(
            path.ancestors()
                .skip(1)
                .take_while(|ancestor| *ancestor != root)
                .map(Path::to_path_buf),
        );
        self.rows = None;
        self.query.clear();
        self.reveal = Some(path.to_path_buf());
    }

    pub(crate) fn options(&self) -> [bool; 4] {
        [
            self.follow_open_file,
            self.open_on_single_click,
            self.compact_dirs,
            self.nest_files,
        ]
    }

    pub(crate) fn set_options(&mut self, options: [bool; 4]) {
        [
            self.follow_open_file,
            self.open_on_single_click,
            self.compact_dirs,
            self.nest_files,
        ] = options;
        self.rows = None;
    }

    pub fn follow_open_file(&self) -> bool {
        self.follow_open_file
    }

    pub fn set_follow_open_file(&mut self, enabled: bool) {
        self.follow_open_file = enabled;
        self.last_open_file = None;
    }

    pub fn open_on_single_click(&self) -> bool {
        self.open_on_single_click
    }

    pub fn set_open_on_single_click(&mut self, enabled: bool) {
        self.open_on_single_click = enabled;
    }

    pub fn creation_parent<'a>(&'a self, root: &'a Path) -> &'a Path {
        if self.query.trim().is_empty()
            && let Some(selected) = self.selected.as_deref()
            && let Some(entry) = self.rows.as_deref().and_then(|rows| {
                rows.iter()
                    .filter_map(TreeRow::entry)
                    .find(|entry| entry.path == selected)
            })
        {
            if entry.is_dir {
                return &entry.path;
            }
            return entry.path.parent().unwrap_or(root);
        }
        root
    }

    pub(crate) fn selected_path(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        active: Option<&Path>,
        file_status: impl Fn(&Path) -> Option<(&'static str, Color32)>,
    ) -> Option<FileBrowserAction> {
        self.poll_visibility(&project.root, ui.ctx());
        self.visibility_notice(ui);
        let search_input = self.search_field(ui);
        self.search_focused = search_input.focused;
        self.focused_row = None;
        let action = if self.query.trim().is_empty() {
            if self.follow_open_file && self.last_open_file.as_deref() != active {
                self.last_open_file = active.map(Path::to_path_buf);
                if self.reveal.is_none()
                    && let Some(path) = active
                {
                    self.reveal(&project.root, path);
                }
            }
            if let Some(search) = &mut self.search {
                search.set_query("");
                search.poll();
            }
            self.tree(ui, project, active, &file_status)
        } else {
            let search = self.search.get_or_insert_with(|| {
                FileSearch::start(
                    project.root.clone(),
                    self.show_hidden,
                    self.visibility.clone(),
                    ui.ctx(),
                )
            });
            search.ui(ui, &project.root, active, self.query.trim(), search_input)
        };
        self.apply_menu_action(action?, &project.root, ui.ctx())
    }

    fn apply_menu_action(
        &mut self,
        action: MenuAction,
        root: &Path,
        ctx: &egui::Context,
    ) -> Option<FileBrowserAction> {
        match action {
            MenuAction::Workspace(action) => return Some(action),
            MenuAction::SetFolderVisibility { path, show } => {
                self.set_folder_visibility(root, path, show, ctx);
            }
            MenuAction::ToggleDirectory(path) => {
                if path == root {
                    self.root_collapsed = !self.root_collapsed;
                } else if !self.expanded.remove(&path) {
                    self.expanded.insert(path);
                }
                self.rows = None;
            }
            MenuAction::Reveal(path) => self.reveal(root, &path),
            MenuAction::CollapseAll => self.collapse_all(),
        }
        ctx.request_repaint();
        None
    }

    fn search_field(&mut self, ui: &mut egui::Ui) -> SearchInput {
        let id = ui.make_persistent_id("project-file-query");
        let mut keys = SearchInput::default();
        let may_interact = ui.memory(|memory| memory.allows_interaction(ui.layer_id()));
        // Let TextEdit handle the initiating character too, including composed text.
        let tree_id = ui.make_persistent_id("project-tree-row");
        let typing_in_tree = may_interact
            && self
                .selected
                .as_ref()
                .is_some_and(|path| ui.memory(|m| m.has_focus(tree_id.with(path))))
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input(|input| {
                !input.modifiers.command
                    && !input.modifiers.ctrl
                    && input
                        .events
                        .iter()
                        .any(|e| matches!(e, egui::Event::Text(text) if !text.trim().is_empty()))
            });
        let opening =
            may_interact && (std::mem::take(&mut self.search_focus_requested) || typing_in_tree);
        if opening {
            ui.memory_mut(|memory| memory.request_focus(id));
            let mut field = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            field
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(self.query.chars().count()),
                )));
            egui::TextEdit::store_state(ui.ctx(), id, field);
        }
        let was_focused = ui.memory(|memory| memory.had_focus_last_frame(id));
        if may_interact
            && was_focused
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.query.clear();
            ui.memory_mut(|memory| memory.surrender_focus(id));
            self.focus_tree();
        }
        if self.query.is_empty() && !ui.memory(|m| m.has_focus(id)) {
            return keys;
        }
        if may_interact && ui.memory(|memory| memory.has_focus(id)) && !self.query.trim().is_empty()
        {
            ui.input_mut(|input| {
                let down = input.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
                let up = input.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
                keys.move_by = down as isize - up as isize;
                keys.open_in_split = input.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter);
                keys.open = keys.open_in_split
                    || input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            });
            if keys.move_by != 0 {
                ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            }
        }

        let mut frame = egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(Stroke::new(1.0_f32, ui.visuals().window_stroke.color))
            .corner_radius(6)
            .inner_margin(theme::INPUT_MARGIN)
            .begin(ui);
        frame.content_ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::CONTROL_GAP;
            let (icon, _) = ui.allocate_exact_size(vec2(13.0, 17.0), egui::Sense::hover());
            icons::paint(ui.painter(), Icon::Find, icon.center(), ui.visuals().weak_text_color());
            let clear_width = 24.0;
            let input_height = theme::CONTROL_HEIGHT - theme::INPUT_MARGIN.sum().y;
            let action_width = clear_width + ui.spacing().item_spacing.x;
            let input = ui
                .add(
                    theme::text_field(&mut self.query)
                        .id(id)
                        .hint_text("Find file by name")
                        .desired_width((ui.available_width() - action_width).max(0.0))
                        .margin(egui::Margin::ZERO)
                        .min_size(vec2(0.0, input_height))
                        .return_key(None)
                        .frame(false),
                )
                .on_hover_text(
                    "Enter opens the selection. Shift+Enter opens it in the right split. Escape clears search.",
                );
            // The click that opened the field was outside its bounds.
            if opening {
                input.request_focus();
            }
            ui.ctx().accesskit_node_builder(id, |node| node.set_label("Find file by name"));
            let close = ui.scope(|ui| {
                ui.spacing_mut().button_padding = vec2(2.0, 1.0);
                icons::toolbar(ui, true, Icon::Close, "Close file search (Esc)")
            }).inner;
            if close.clicked() {
                self.query.clear();
                input.surrender_focus();
                self.focus_tree();
            }
            keys.focused = may_interact && input.has_focus();
        });
        if keys.focused {
            frame.frame.stroke.color = ui.visuals().hyperlink_color;
        }
        frame.end(ui);
        ui.add_space(2.0);
        keys
    }

    fn tree(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        active: Option<&Path>,
        file_status: &impl Fn(&Path) -> Option<(&'static str, Color32)>,
    ) -> Option<MenuAction> {
        let tree_id = ui.make_persistent_id("project-tree-row");
        if self.rows.is_none() {
            let mut rows = vec![TreeRow::Entry {
                siblings: Arc::from([Entry {
                    path: project.root.clone(),
                    name: project.name.clone(),
                    is_dir: true,
                }]),
                index: 0,
                compact_name: None,
                depth: 0,
                expanded: !self.root_collapsed,
            }];
            if !self.root_collapsed {
                self.append_directory(project, &project.root, 1, &mut rows);
            }
            if let Some(selected) = &mut self.selected
                && let Some(path) = selected
                    .ancestors()
                    .find(|ancestor| rows.iter().any(|row| row.path() == Some(*ancestor)))
                && path != selected
            {
                *selected = path.to_path_buf();
            }
            self.rows = Some(rows);
        }

        let visibility = self
            .can_edit_visibility()
            .then_some(self.visibility.as_ref());
        let rows = self.rows.as_deref().expect("tree rows are built above");
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt((ui.ctx().viewport_id(), "project-tree"))
            .auto_shrink([false, false]);
        let focus_tree = ui.memory(|memory| memory.allows_interaction(ui.layer_id()))
            && std::mem::take(&mut self.tree_focus_requested);
        let reveal = self.reveal.take().or_else(|| {
            focus_tree.then(|| {
                self.selected
                    .clone()
                    .unwrap_or_else(|| project.root.clone())
            })
        });
        if let Some(path) = reveal.as_deref()
            && let Some(index) = rows.iter().position(|row| row.path() == Some(path))
        {
            self.selected = Some(path.to_path_buf());
            let offset = index as f32 * TREE_ROW_HEIGHT - ui.available_height() * 0.30;
            scroll = scroll.vertical_scroll_offset(offset.max(0.0));
        }
        if focus_tree && let Some(path) = &self.selected {
            ui.memory_mut(|memory| memory.request_focus(tree_id.with(path)));
        }
        let focused = self
            .selected
            .as_ref()
            .is_some_and(|path| ui.memory(|memory| memory.has_focus(tree_id.with(path))));

        let mut action = None;
        let last_clicked_row =
            if ui.input(|input| input.pointer.button_clicked(egui::PointerButton::Primary)) {
                self.last_clicked_row.take()
            } else {
                None
            };
        if focused
            && ui.memory(|memory| memory.allows_interaction(ui.layer_id()))
            && !egui::Popup::is_any_open(ui.ctx())
            && let Some(selected) = self.selected.as_deref()
        {
            let selection = if reveal.is_none() {
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter))
                {
                    action = rows
                        .iter()
                        .find_map(|row| row.entry().filter(|entry| entry.path == selected))
                        .and_then(open_in_right_split);
                    None
                } else {
                    tree_key(ui).and_then(|key| {
                        let index = rows.iter().position(|row| row.path() == Some(selected))?;
                        let (next, choice) = navigate_tree(rows, index, key);
                        action = choice;
                        next
                    })
                }
            } else {
                None
            };
            if let Some(next) = selection {
                self.selected = rows[next].path().map(Path::to_path_buf);
                let top = next as f32 * TREE_ROW_HEIGHT;
                let height = ui.available_height().max(TREE_ROW_HEIGHT);
                let offset = self
                    .scroll_offset
                    .clamp((top + TREE_ROW_HEIGHT - height).max(0.0), top);
                scroll = scroll.vertical_scroll_offset(offset);
            }
            if let Some(path) = &self.selected {
                let id = tree_id.with(path);
                ui.memory_mut(|memory| {
                    if !memory.has_focus(id) {
                        memory.request_focus(id);
                    }
                    memory.set_focus_lock_filter(id, tree_focus_filter());
                });
            }
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let output = scroll.show_rows(ui, TREE_ROW_HEIGHT, rows.len(), |ui, range| {
                for row in &rows[range] {
                    match row {
                        TreeRow::Entry {
                            siblings,
                            compact_name,
                            index,
                            depth,
                            expanded,
                        } => {
                            let entry = &siblings[*index];
                            let root = entry.path == project.root;
                            let status =
                                (!entry.is_dir).then(|| file_status(&entry.path)).flatten();
                            let (response, disclosure) = project_row(
                                ui,
                                tree_id.with(&entry.path),
                                entry,
                                ProjectRow {
                                    depth: *depth,
                                    expanded: *expanded,
                                    root,
                                    ancestor: entry.is_dir
                                        && active.is_some_and(|path| path.starts_with(&entry.path)),
                                    compact_name: compact_name.as_deref(),
                                    active: active == Some(entry.path.as_path()),
                                    selected: self.selected.as_ref() == Some(&entry.path),
                                    status,
                                },
                            );
                            if !root && response.drag_started() {
                                response.dnd_set_drag_payload(DragEntry {
                                    root: project.root.clone(),
                                    source: entry.path.clone(),
                                });
                            }
                            if entry.is_dir
                                && response.enabled()
                                && let Some(drag) = response.dnd_hover_payload::<DragEntry>()
                                && drag.accepts(&project.root, &entry.path)
                            {
                                ui.painter().rect_stroke(
                                    response.rect,
                                    4.,
                                    egui::Stroke::new(1.5_f32, theme::colors(ui.ctx()).accent),
                                    egui::StrokeKind::Inside,
                                );
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                if response.dnd_release_payload::<DragEntry>().is_some() {
                                    action = Some(MenuAction::Workspace(
                                        FileBrowserAction::ReviewMove {
                                            source: drag.source.clone(),
                                            folder: entry.path.clone(),
                                        },
                                    ));
                                }
                            }
                            if (response.clicked()
                                || response.secondary_clicked()
                                || response.has_focus())
                                && self.selected.as_ref() != Some(&entry.path)
                            {
                                self.selected = Some(entry.path.clone());
                                ui.ctx().request_repaint();
                            }
                            if response.secondary_clicked() {
                                response.request_focus();
                            }
                            if response.clicked() {
                                response.request_focus();
                                let pointer = response.clicked_by(egui::PointerButton::Primary);
                                let disclosure_clicked = disclosure.is_some_and(|rect| {
                                    response
                                        .interact_pointer_pos()
                                        .is_some_and(|pos| rect.contains(pos))
                                });
                                let double_click = if pointer && !disclosure_clicked {
                                    let now = ui.input(|input| input.time);
                                    let delay = ui.ctx().options(|options| {
                                        options.input_options.max_double_click_delay
                                    });
                                    let double_click =
                                        last_clicked_row.is_some_and(|(id, time)| {
                                            id == response.id && now - time < delay
                                        });
                                    if !double_click {
                                        self.last_clicked_row = Some((response.id, now));
                                    }
                                    double_click
                                } else {
                                    false
                                };
                                if !pointer
                                    || double_click
                                    || disclosure_clicked
                                    || (!entry.is_dir && self.open_on_single_click)
                                {
                                    action = Some(activate_entry(entry));
                                }
                            }
                            if response.has_focus() {
                                ui.memory_mut(|memory| {
                                    memory.set_focus_lock_filter(response.id, tree_focus_filter());
                                });
                            }
                            let menu = if root {
                                root_context_menu(&response, &project.root, active)
                            } else {
                                entry_context_menu(
                                    &response,
                                    entry,
                                    &project.root,
                                    *expanded,
                                    false,
                                    Self::folder_visibility(visibility, &project.root, entry),
                                )
                            };
                            if let Some(choice) = menu {
                                action = Some(choice);
                            }
                        }
                        TreeRow::Message { text, depth, error } => {
                            status_row(
                                ui,
                                text,
                                *depth,
                                if *error {
                                    ui.visuals().error_fg_color
                                } else {
                                    ui.visuals().weak_text_color()
                                },
                            );
                        }
                    }
                }
            });
            self.scroll_offset = output.state.offset.y;
            let mut background = output.inner_rect;
            background.min.y += (output.content_size.y - output.state.offset.y).max(0.0);
            if background.is_positive() {
                let response = ui.interact(
                    background,
                    ui.make_persistent_id("project-tree-background"),
                    egui::Sense::click(),
                );
                if let Some(choice) = root_context_menu(&response, &project.root, active) {
                    action = Some(choice);
                }
            }
        });
        self.focused_row = self
            .selected
            .as_ref()
            .map(|path| tree_id.with(path))
            .filter(|&id| ui.memory(|memory| memory.has_focus(id)));
        action
    }

    fn append_directory(
        &mut self,
        project: &Project,
        directory: &Path,
        depth: usize,
        rows: &mut Vec<TreeRow>,
    ) {
        let listing = self
            .listings
            .entry(directory.to_path_buf())
            .or_insert_with(|| {
                project
                    .entries(directory, self.show_hidden, Some(&self.visibility))
                    .map(Arc::from)
                    .map_err(|error| error.to_string())
            })
            .clone();
        match listing {
            Ok(entries) if !entries.is_empty() => {
                let nested = if self.nest_files {
                    nested_files(&entries)
                } else {
                    HashMap::new()
                };
                let children: HashSet<_> = nested.values().flatten().copied().collect();
                for (index, entry) in entries.iter().enumerate() {
                    if children.contains(&index) {
                        continue;
                    }
                    let expanded = entry.is_dir && self.expanded.contains(&entry.path);
                    // Merge only folders that the user has expanded. Never probe unopened directories.
                    let mut compact_name = None;
                    let mut row_depth = depth;
                    if self.compact_dirs
                        && entries.len() == 1
                        && entry.is_dir
                        && directory != project.root
                        && let Some(TreeRow::Entry {
                            siblings,
                            index,
                            compact_name: name,
                            depth: parent_depth,
                            ..
                        }) = rows.last()
                        && siblings[*index].path == directory
                        && self.reveal.as_deref() != Some(directory)
                    {
                        let prefix = name.as_ref().unwrap_or(&siblings[*index].name);
                        compact_name = Some(format!("{prefix}/{}", entry.name));
                        row_depth = *parent_depth;
                        if self.selected.as_deref() == Some(directory) {
                            self.selected = Some(entry.path.clone());
                        }
                        rows.pop();
                    }
                    rows.push(TreeRow::Entry {
                        siblings: Arc::clone(&entries),
                        index,
                        compact_name,
                        depth: row_depth,
                        expanded,
                    });
                    if expanded {
                        self.append_directory(project, &entry.path, row_depth + 1, rows);
                    }
                    if let Some(attached) = nested.get(&index) {
                        for &child in attached {
                            rows.push(TreeRow::Entry {
                                siblings: Arc::clone(&entries),
                                index: child,
                                compact_name: None,
                                depth: row_depth + 1,
                                expanded: false,
                            });
                        }
                    }
                }
            }
            Ok(_) => rows.push(TreeRow::Message {
                text: "Empty folder".into(),
                depth,
                error: false,
            }),
            Err(text) => rows.push(TreeRow::Message {
                text,
                depth,
                error: true,
            }),
        }
    }
}

fn nested_files(entries: &[Entry]) -> HashMap<usize, Vec<usize>> {
    let names: HashMap<_, _> = entries
        .iter()
        .enumerate()
        .filter(|(_, file)| !file.is_dir)
        .map(|(i, file)| (file.name.as_str(), i))
        .collect();
    let mut parents = HashMap::new();
    for (i, file) in entries.iter().enumerate().filter(|(_, file)| !file.is_dir) {
        let name = &file.name;
        let parent = if let Some(base) = name.strip_suffix(".map") {
            Some(base.to_owned())
        } else if let Some((stem, ext)) = name.rsplit_once('.') {
            stem.strip_suffix(".test")
                .or_else(|| stem.strip_suffix(".spec"))
                .map(|base| format!("{base}.{ext}"))
                .or_else(|| {
                    stem.strip_prefix("test_")
                        .filter(|_| ext == "py")
                        .map(|base| format!("{base}.py"))
                })
        } else {
            None
        };
        if let Some(parent) = parent.and_then(|key| names.get(key.as_str())) {
            parents.insert(i, *parent);
        }
    }
    // A test file can itself have a source map. Flatten chains under the visible owner.
    let mut groups = HashMap::<usize, Vec<usize>>::new();
    for index in 0..entries.len() {
        let mut owner = index;
        // Every parent name is strictly shorter than its child.
        while let Some(&next) = parents.get(&owner) {
            owner = next;
        }
        if owner != index {
            groups.entry(owner).or_default().push(index);
        }
    }
    groups
}

impl TreeRow {
    fn entry(&self) -> Option<&Entry> {
        match self {
            Self::Entry {
                siblings, index, ..
            } => Some(&siblings[*index]),
            Self::Message { .. } => None,
        }
    }

    fn path(&self) -> Option<&Path> {
        self.entry().map(|entry| entry.path.as_path())
    }

    fn expanded(&self) -> bool {
        matches!(self, Self::Entry { expanded: true, .. })
    }
}

fn tree_focus_filter() -> egui::EventFilter {
    egui::EventFilter {
        horizontal_arrows: true,
        vertical_arrows: true,
        ..Default::default()
    }
}

fn tree_key(ui: &egui::Ui) -> Option<(egui::Key, usize)> {
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Enter, F4, Home};
    let key = ui.input_mut(|input| {
        [
            ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Home, End, Enter, F4,
        ]
        .into_iter()
        .find_map(|key| {
            let count = input.count_and_consume_key(egui::Modifiers::NONE, key);
            (count > 0).then_some((key, count))
        })
    });
    if key.is_some() {
        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    key
}

fn navigate_tree(
    rows: &[TreeRow],
    index: usize,
    (key, count): (egui::Key, usize),
) -> (Option<usize>, Option<MenuAction>) {
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Enter, F4, Home};
    let row = &rows[index];
    let entry = row.entry().expect("keyboard selection is a project entry");
    let next = match key {
        ArrowUp => (0..index)
            .rev()
            .filter(|&i| rows[i].entry().is_some())
            .take(count)
            .last(),
        ArrowDown => (index + 1..rows.len())
            .filter(|&i| rows[i].entry().is_some())
            .take(count)
            .last(),
        Home => Some(0),
        End => rows.iter().rposition(|row| row.entry().is_some()),
        ArrowLeft if row.expanded() => return (None, Some(activate_entry(entry))),
        ArrowLeft => rows[..index].iter().rposition(|candidate| {
            candidate
                .path()
                .is_some_and(|path| entry.path.starts_with(path))
        }),
        ArrowRight if entry.is_dir && !row.expanded() => {
            return (None, Some(activate_entry(entry)));
        }
        ArrowRight if row.expanded() => rows
            .get(index + 1)
            .and_then(TreeRow::path)
            .filter(|child| child.starts_with(&entry.path))
            .map(|_| index + 1),
        Enter => return (None, Some(activate_entry(entry))),
        F4 if !entry.is_dir => return (None, Some(activate_entry(entry))),
        _ => None,
    };
    (next, None)
}

struct ProjectRow<'a> {
    compact_name: Option<&'a str>,
    ancestor: bool,
    depth: usize,
    expanded: bool,
    root: bool,
    active: bool,
    selected: bool,
    status: Option<(&'static str, Color32)>,
}

fn project_row(
    ui: &mut egui::Ui,
    id: egui::Id,
    entry: &Entry,
    row: ProjectRow<'_>,
) -> (egui::Response, Option<egui::Rect>) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), TREE_ROW_HEIGHT));
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());
    response.widget_info(|| {
        let label = match (row.active, row.status) {
            (true, Some((status, _))) => format!("{}, open in editor, {status}", entry.name),
            (true, None) => format!("{}, open in editor", entry.name),
            (false, Some((status, _))) => format!("{}, {status}", entry.name),
            (false, None) => entry.name.clone(),
        };
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            row.selected,
            label,
        )
    });
    let painter = ui.painter_at(rect);
    let background = rect.shrink2(vec2(0.0, 1.0));
    if response.has_focus() {
        painter.rect_filled(background, 4, ui.visuals().selection.bg_fill);
        painter.rect_stroke(
            background,
            4,
            Stroke::new(1.0_f32, ui.visuals().hyperlink_color),
            egui::StrokeKind::Inside,
        );
    } else if row.selected || response.hovered() {
        painter.rect_filled(background, 4, ui.visuals().widgets.hovered.bg_fill);
    } else if row.active {
        painter.rect_filled(
            background,
            4,
            ui.visuals().selection.bg_fill.gamma_multiply(0.52),
        );
    }
    if row.active {
        painter.vline(
            background.left() + 1.0,
            background.shrink(5.0).y_range(),
            Stroke::new(2.0_f32, ui.visuals().hyperlink_color),
        );
    }

    let depth = row
        .depth
        .min(((rect.width() - 69.0) / INDENT).max(0.0) as usize);
    let y = rect.center().y;
    let left = rect.left() + 8.0 + depth as f32 * INDENT;
    for ancestor in 0..depth {
        painter.vline(
            rect.left() + 8.0 + ancestor as f32 * INDENT,
            rect.y_range(),
            Stroke::new(1.0_f32, ui.visuals().weak_text_color().gamma_multiply(0.18)),
        );
    }
    let disclosure = entry.is_dir.then(|| {
        let center = pos2(left, y);
        icons::paint_disclosure(
            &painter,
            center,
            row.expanded,
            ui.visuals().weak_text_color(),
        );
        egui::Rect::from_center_size(center, vec2(16.0, rect.height()))
    });
    let icon = pos2(left + 15.0, y);
    if row.root || row.ancestor {
        draw_folder_icon(&painter, icon, row.expanded, ui.visuals().hyperlink_color);
    } else {
        draw_project_icon(&painter, icon, entry, row.expanded, theme::colors(ui.ctx()));
    }

    let mut label = RichText::new(row.compact_name.unwrap_or(&entry.name))
        .size(egui::TextStyle::Button.resolve(ui.style()).size)
        .color(
            row.status
                .map_or(ui.visuals().text_color(), |(_, color)| color),
        );
    if row.ancestor {
        label = label.color(ui.visuals().hyperlink_color);
    }
    if row.root || row.ancestor {
        label = label.strong();
    }
    let mut right = rect.right() - 6.0;
    if let Some((_, tone)) = row.status {
        painter.circle_filled(pos2(right - 3., y), 2.5, tone);
        right -= 10.;
    }
    row_text(ui, rect, (left + 27.0)..=right, y, label, egui::Align::Min);
    let response = response.on_hover_text_at_pointer({
        let mut tooltip = entry.path.display().to_string();
        if let Some((status, _)) = row.status {
            tooltip.push_str("\nGit: ");
            tooltip.push_str(status);
        }
        tooltip
    });
    (response, disclosure)
}

fn draw_project_icon(
    painter: &egui::Painter,
    origin: egui::Pos2,
    entry: &Entry,
    expanded: bool,
    colors: theme::UiPalette,
) {
    if entry.is_dir {
        draw_folder_icon(painter, origin, expanded, colors.muted);
    } else {
        icons::paint_file_type(painter, origin, &entry.path, colors);
    }
}

fn search_result_row(
    ui: &mut egui::Ui,
    entry: &Entry,
    active: Option<&Path>,
    parent: &str,
    keyboard_focus: bool,
) -> egui::Response {
    let selected = active == Some(entry.path.as_path());
    let response = list_row(
        ui,
        &entry.path,
        SEARCH_ROW_HEIGHT,
        selected,
        keyboard_focus,
        || format!("{}, {parent}", entry.name),
    );
    let rect = response.rect;
    let y = rect.top() + 13.0;
    draw_project_icon(
        &ui.painter_at(rect),
        pos2(rect.left() + 23.0, y),
        entry,
        false,
        theme::colors(ui.ctx()),
    );

    let text_range = (rect.left() + 35.0)..=(rect.right() - 8.0);
    row_text(
        ui,
        rect,
        text_range.clone(),
        y,
        RichText::new(&entry.name).color(ui.visuals().text_color()),
        egui::Align::Min,
    );
    row_text(
        ui,
        rect,
        text_range,
        rect.bottom() - 11.0,
        RichText::new(parent)
            .small()
            .color(ui.visuals().weak_text_color()),
        egui::Align::Min,
    );
    response.on_hover_text(entry.path.display().to_string())
}

fn activate_entry(entry: &Entry) -> MenuAction {
    if entry.is_dir {
        MenuAction::ToggleDirectory(entry.path.clone())
    } else {
        MenuAction::Workspace(FileBrowserAction::Open(entry.path.clone()))
    }
}

fn open_in_right_split(entry: &Entry) -> Option<MenuAction> {
    (!entry.is_dir)
        .then(|| MenuAction::Workspace(FileBrowserAction::OpenInRightSplit(entry.path.clone())))
}

fn folder_visibility_label(show: bool) -> &'static str {
    if show {
        "Always Show Folder"
    } else {
        "Use Default Folder Visibility"
    }
}

fn entry_context_menu(
    response: &egui::Response,
    entry: &Entry,
    root: &Path,
    expanded: bool,
    in_search: bool,
    folder_visibility: Option<bool>,
) -> Option<MenuAction> {
    theme::context_menu(response)
        .show(|ui| {
            let activate = match (entry.is_dir, expanded) {
                (true, true) => "Collapse Folder",
                (true, false) => "Expand Folder",
                (false, _) => "Open File",
            };
            let icon = if entry.is_dir {
                Icon::Project
            } else {
                Icon::File
            };
            if ui.add(icons::button(icon, activate)).clicked() {
                ui.close();
                return Some(activate_entry(entry));
            }
            if entry.is_dir {
                if let Some(action) = create_entry_menu(ui, &entry.path) {
                    return Some(action);
                }
                if let Some(show) = folder_visibility
                    && ui
                        .add(icons::button(Icon::Reveal, folder_visibility_label(show)))
                        .clicked()
                {
                    ui.close();
                    return Some(MenuAction::SetFolderVisibility {
                        path: entry.path.clone(),
                        show,
                    });
                }
            } else {
                if ui
                    .add(icons::button(Icon::Split, "Open in Right Split"))
                    .clicked()
                {
                    ui.close();
                    return open_in_right_split(entry);
                }
                if ui.add(icons::button(Icon::File, "Preview File")).clicked() {
                    ui.close();
                    return Some(MenuAction::Workspace(FileBrowserAction::Preview(
                        entry.path.clone(),
                    )));
                }
                if ui
                    .add(icons::button(Icon::History, "Local History…"))
                    .clicked()
                {
                    ui.close();
                    return Some(MenuAction::Workspace(FileBrowserAction::LocalHistory(
                        entry.path.clone(),
                    )));
                }
            }
            if in_search
                && ui
                    .add(icons::button(Icon::Reveal, "Reveal in Project"))
                    .clicked()
            {
                ui.close();
                return Some(MenuAction::Reveal(entry.path.clone()));
            }

            ui.separator();
            if ui
                .add(icons::button(Icon::Project, "Show in File Manager"))
                .clicked()
            {
                ui.close();
                return Some(MenuAction::Workspace(
                    FileBrowserAction::RevealInFileManager(entry.path.clone()),
                ));
            }
            if ui
                .add(icons::button(Icon::Terminal, "Open Terminal Here"))
                .clicked()
            {
                ui.close();
                let folder = if entry.is_dir {
                    &entry.path
                } else {
                    entry.path.parent().unwrap_or(root)
                };
                return Some(MenuAction::Workspace(FileBrowserAction::OpenTerminal(
                    folder.to_path_buf(),
                )));
            }
            if ui.add(icons::button(Icon::Copy, "Copy Path")).clicked() {
                ui.ctx().copy_text(entry.path.display().to_string());
                ui.close();
            }
            if let Ok(relative) = entry.path.strip_prefix(root)
                && ui
                    .add(icons::button(Icon::Copy, "Copy Relative Path"))
                    .clicked()
            {
                ui.ctx().copy_text(relative.display().to_string());
                ui.close();
            }
            if ui.add(icons::button(Icon::Copy, "Copy Name")).clicked() {
                ui.ctx().copy_text(entry.name.clone());
                ui.close();
            }
            ui.separator();
            use crate::project::EntryOperation;
            for (operation, icon) in [
                (EntryOperation::Rename, Icon::Edit),
                (EntryOperation::Move, Icon::Forward),
                (EntryOperation::Duplicate, Icon::Copy),
                (EntryOperation::Trash, Icon::Trash),
            ] {
                if ui
                    .add(icons::button(icon, format!("{}…", operation.label())))
                    .clicked()
                {
                    ui.close();
                    return Some(MenuAction::Workspace(FileBrowserAction::Manage {
                        path: entry.path.clone(),
                        operation,
                    }));
                }
            }
            None
        })
        .and_then(|menu| menu.inner)
}

fn root_context_menu(
    response: &egui::Response,
    root: &Path,
    active: Option<&Path>,
) -> Option<MenuAction> {
    theme::context_menu(response)
        .show(|ui| {
            if let Some(action) = create_entry_menu(ui, root) {
                return Some(action);
            }
            ui.separator();
            if let Some(path) = active.filter(|path| *path != root && path.starts_with(root))
                && ui
                    .add(icons::button(Icon::Reveal, "Reveal Open File"))
                    .clicked()
            {
                ui.close();
                return Some(MenuAction::Reveal(path.to_path_buf()));
            }
            if ui
                .add(icons::button(Icon::Collapse, "Collapse All Folders"))
                .clicked()
            {
                ui.close();
                return Some(MenuAction::CollapseAll);
            }
            if ui
                .add(icons::button(
                    Icon::Refresh,
                    "Refresh Files and Configurations",
                ))
                .clicked()
            {
                ui.close();
                return Some(MenuAction::Workspace(FileBrowserAction::Refresh));
            }
            ui.separator();
            if ui
                .add(icons::button(Icon::Project, "Show in File Manager"))
                .clicked()
            {
                ui.close();
                return Some(MenuAction::Workspace(
                    FileBrowserAction::RevealInFileManager(root.to_path_buf()),
                ));
            }
            if ui
                .add(icons::button(Icon::Terminal, "Open Terminal Here"))
                .clicked()
            {
                ui.close();
                return Some(MenuAction::Workspace(FileBrowserAction::OpenTerminal(
                    root.to_path_buf(),
                )));
            }
            if ui
                .add(icons::button(Icon::Copy, "Copy Project Path"))
                .clicked()
            {
                ui.ctx().copy_text(root.display().to_string());
                ui.close();
            }
            None
        })
        .and_then(|menu| menu.inner)
}

fn create_entry_menu(ui: &mut egui::Ui, parent: &Path) -> Option<MenuAction> {
    for (label, directory, icon) in [
        ("New File…", false, Icon::NewFile),
        ("New Folder…", true, Icon::NewFolder),
    ] {
        if ui.add(icons::button(icon, label)).clicked() {
            ui.close();
            return Some(MenuAction::Workspace(FileBrowserAction::Create {
                parent: parent.to_path_buf(),
                directory,
            }));
        }
    }
    None
}

fn status_row(ui: &mut egui::Ui, text: &str, depth: usize, color: Color32) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), TREE_ROW_HEIGHT));
    let inset = (35.0 + depth as f32 * INDENT).min(rect.width() * 0.56);
    row_text(
        ui,
        rect,
        (rect.left() + inset)..=(rect.right() - 8.0),
        rect.center().y,
        RichText::new(text).small().color(color),
        egui::Align::Min,
    );
}

fn draw_folder_icon(painter: &egui::Painter, origin: egui::Pos2, expanded: bool, color: Color32) {
    let point = |x, y| origin + vec2(x, y);
    let stroke = Stroke::new(1.15_f32, color);
    painter.add(egui::Shape::closed_line(
        vec![
            point(-5.4, -4.7),
            point(-1.5, -4.7),
            point(0.2, -2.9),
            point(5.5, -2.9),
            point(5.5, 4.6),
            point(-5.4, 4.6),
        ],
        stroke,
    ));
    if expanded {
        painter.line_segment([point(-4.3, 0.2), point(4.5, 0.2)], stroke);
    }
}

pub(crate) struct SearchItem {
    lowercase_name: String,
    pub entry: Entry,
}

pub(crate) enum SearchUpdate {
    Items(Vec<SearchItem>),
    Done { limited: bool, skipped: usize },
}

struct FileSearch {
    updates: mpsc::Receiver<SearchUpdate>,
    items: Vec<SearchItem>,
    running: bool,
    limited: bool,
    skipped: usize,
    query: String,
    matches: Vec<usize>,
    match_count: usize,
    selected: usize,
    scroll_offset: f32,
}

impl FileSearch {
    fn start(
        root: PathBuf,
        show_hidden: bool,
        visibility: Arc<FileVisibility>,
        ctx: &egui::Context,
    ) -> Self {
        let (sender, updates) = mpsc::channel();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let worker = thread::Builder::new()
            .name("sill-file-search".into())
            .spawn(move || {
                let send = |update| {
                    if sender.send(update).is_err() {
                        return false;
                    }
                    ctx.request_repaint_of(viewport);
                    true
                };
                scan_files(&root, show_hidden, &visibility, send);
            });
        Self {
            updates,
            items: Vec::new(),
            running: worker.is_ok(),
            limited: false,
            skipped: usize::from(worker.is_err()),
            query: String::new(),
            matches: Vec::new(),
            match_count: 0,
            selected: 0,
            scroll_offset: 0.0,
        }
    }

    fn set_query(&mut self, query: &str) -> bool {
        let query = query.to_lowercase();
        if self.query == query {
            return false;
        }
        self.query = query;
        self.matches.clear();
        self.match_count = 0;
        self.selected = 0;
        self.update_matches(0);
        true
    }

    fn move_selection(&mut self, move_by: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(move_by)
            .min(self.matches.len().saturating_sub(1));
    }

    fn poll(&mut self) {
        let first = self.items.len();
        loop {
            match self.updates.try_recv() {
                Ok(SearchUpdate::Items(mut entries)) => self.items.append(&mut entries),
                Ok(SearchUpdate::Done { limited, skipped }) => {
                    self.running = false;
                    self.limited = limited;
                    self.skipped = skipped;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.running = false;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        self.update_matches(first);
    }

    fn update_matches(&mut self, first: usize) {
        if self.query.is_empty() {
            return;
        }
        for (index, item) in self.items.iter().enumerate().skip(first) {
            if item.lowercase_name.contains(&self.query) {
                self.match_count += 1;
                if self.matches.len() < SEARCH_RESULTS {
                    self.matches.push(index);
                }
            }
        }
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        active: Option<&Path>,
        query: &str,
        input: SearchInput,
    ) -> Option<MenuAction> {
        let changed = self.set_query(query);
        self.poll();
        self.move_selection(input.move_by);

        let caption = if self.running && self.match_count == 0 {
            "Searching files…".to_owned()
        } else if self.match_count == 0 {
            "No matching files".to_owned()
        } else if self.match_count > self.matches.len() {
            format!(
                "First {} of {} matches",
                self.matches.len(),
                self.match_count
            )
        } else if self.match_count == 1 {
            "1 matching file".to_owned()
        } else {
            format!("{} matching files", self.match_count)
        };
        ui.horizontal(|ui| {
            if self.running {
                ui.add(egui::Spinner::new().size(12.0));
            }
            ui.label(
                RichText::new(caption)
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
        });
        if self.limited {
            ui.label(
                RichText::new("Project search limit reached")
                    .small()
                    .color(ui.visuals().warn_fg_color),
            );
        }
        if self.skipped > 0 {
            ui.label(
                RichText::new("Some folders couldn’t be searched")
                    .small()
                    .color(ui.visuals().warn_fg_color),
            );
        }

        let mut action = if input.open {
            self.matches.get(self.selected).and_then(|&index| {
                let entry = &self.items[index].entry;
                if input.open_in_split {
                    open_in_right_split(entry)
                } else {
                    Some(activate_entry(entry))
                }
            })
        } else {
            None
        };
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt((ui.ctx().viewport_id(), "project-search"))
                .auto_shrink([false, false]);
            if input.move_by != 0 && !self.matches.is_empty() {
                let top = self.selected as f32 * SEARCH_ROW_HEIGHT;
                let height = ui.available_height().max(SEARCH_ROW_HEIGHT);
                let bottom = top + SEARCH_ROW_HEIGHT;
                let offset = self.scroll_offset.clamp((bottom - height).max(0.0), top);
                scroll = scroll.vertical_scroll_offset(offset);
            } else if changed {
                scroll = scroll.vertical_scroll_offset(0.0);
            }
            let output =
                scroll.show_rows(ui, SEARCH_ROW_HEIGHT, self.matches.len(), |ui, range| {
                    for position in range {
                        let index = self.matches[position];
                        let entry = &self.items[index].entry;
                        let parent = entry
                            .path
                            .parent()
                            .and_then(|parent| parent.strip_prefix(root).ok())
                            .filter(|parent| !parent.as_os_str().is_empty())
                            .map_or_else(|| ".".into(), |parent| parent.to_string_lossy());
                        let keyboard_focus = input.focused && position == self.selected;
                        let response =
                            search_result_row(ui, entry, active, &parent, keyboard_focus);
                        if response.clicked() {
                            action = Some(activate_entry(entry));
                        }
                        if let Some(choice) =
                            entry_context_menu(&response, entry, root, false, true, None)
                        {
                            action = Some(choice);
                        }
                    }
                });
            self.scroll_offset = output.state.offset.y;
        });
        action
    }
}

fn scan_files(
    root: &Path,
    show_hidden: bool,
    visibility: &FileVisibility,
    send: impl FnMut(SearchUpdate) -> bool,
) {
    scan_project_entries(root, show_hidden, false, false, Some(visibility), send);
}

pub(crate) fn scan_project_files(
    root: &Path,
    show_hidden: bool,
    exclude_git: bool,
    send: impl FnMut(SearchUpdate) -> bool,
) {
    scan_project_entries(root, show_hidden, exclude_git, false, None, send);
}

pub(crate) fn scan_project_entries(
    root: &Path,
    show_hidden: bool,
    exclude_git: bool,
    include_directories: bool,
    visibility: Option<&FileVisibility>,
    mut send: impl FnMut(SearchUpdate) -> bool,
) {
    let Ok(project) = Project::open(root) else {
        send(SearchUpdate::Done {
            limited: false,
            skipped: 1,
        });
        return;
    };
    let mut pending = VecDeque::from([project.root.clone()]);
    let mut batch = Vec::new();
    let mut queued = 1;
    let mut files = 0;
    let mut limited = false;
    let mut skipped = 0;
    'directory: while let Some(directory) = pending.pop_front() {
        let entries = match project.entries(&directory, show_hidden, visibility) {
            Ok(entries) => entries,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        for entry in entries {
            if entry.is_dir {
                if exclude_git && entry.name.eq_ignore_ascii_case(".git") {
                    continue;
                }
                if queued == SEARCH_DIRS {
                    limited = true;
                    continue;
                }
                pending.push_back(entry.path.clone());
                queued += 1;
                if !include_directories {
                    continue;
                }
            } else {
                if files == SEARCH_FILES {
                    limited = true;
                    break 'directory;
                }
                files += 1;
            }
            batch.push(SearchItem {
                lowercase_name: entry.name.to_lowercase(),
                entry,
            });
            if batch.len() >= 128 && !send(SearchUpdate::Items(std::mem::take(&mut batch))) {
                return;
            }
        }
    }
    if !batch.is_empty() && !send(SearchUpdate::Items(batch)) {
        return;
    }
    send(SearchUpdate::Done { limited, skipped });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn drag_excludes_other_roots_self_and_descendants() {
        let root = Path::new("root");
        let entry = DragEntry {
            root: root.into(),
            source: root.join("src"),
        };
        assert!(entry.accepts(root, &root.join("other")));
        assert!(!entry.accepts(root, root));
        assert!(!entry.accepts(root, &root.join("src/sub")));
        assert!(!entry.accepts(Path::new("elsewhere"), Path::new("elsewhere/sub")));
    }

    #[test]
    fn nesting_preserves_maps_of_test_files_and_ignores_folders() {
        let files = [
            "main.ts",
            "main.test.ts",
            "main.test.ts.map",
            "main.ts.map",
            "main.py",
            "test_main.py",
            "lib",
            "lib.map",
        ]
        .map(|name| Entry {
            path: name.into(),
            name: name.into(),
            is_dir: name == "lib",
        });
        let groups = nested_files(&files);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[&0], [1, 2, 3]);
        assert_eq!(groups[&4], [5]);
    }

    #[test]
    fn search_field_keeps_the_project_pane_width_when_query_is_entered() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let mut browser = FileBrowser::default();
        let mut widths = Vec::new();

        for query in ["", "app", "app.ts", "app.ts", ""] {
            browser.query = query.into();
            let _output = ctx.run(egui::RawInput::default(), |ctx| {
                let panel = egui::SidePanel::left("project")
                    .default_width(272.0)
                    .resizable(true)
                    .show(ctx, |ui| {
                        browser.search_field(ui);
                    });
                widths.push(panel.response.rect.width());
            });
        }

        assert!(
            widths.iter().all(|width| (width - widths[0]).abs() < 1.0),
            "{widths:?}"
        );
    }

    #[test]
    fn arrow_keys_select_and_scroll_search_matches_without_leaking_enter() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        for index in 0..12 {
            fs::write(root.path().join(format!("sample-{index:02}.txt")), "")?;
        }
        let project = Project::open(root.path())?;
        let (sender, updates) = mpsc::channel();
        scan_files(&project.root, false, &FileVisibility::default(), |update| {
            sender.send(update).is_ok()
        });
        drop(sender);
        let mut browser = FileBrowser {
            query: ".txt".into(),
            search: Some(FileSearch {
                updates,
                items: Vec::new(),
                running: true,
                limited: false,
                skipped: 0,
                query: String::new(),
                matches: Vec::new(),
                match_count: 0,
                selected: 0,
                scroll_offset: 0.0,
            }),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let render = |browser: &mut FileBrowser, events| {
            let mut opened = None;
            let mut enter_forwarded = false;
            let _output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        pos2(0.0, 0.0),
                        vec2(430.0, 150.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("project").show(ctx, |ui| {
                        opened = browser.ui(ui, &project, None, |_| None);
                    });
                    enter_forwarded = ctx.input(|input| input.key_pressed(egui::Key::Enter));
                },
            );
            (opened, enter_forwarded)
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };

        browser.focus_search();
        assert_eq!(render(&mut browser, vec![]), (None, false));
        assert_eq!(
            render(&mut browser, vec![key(egui::Key::ArrowDown); 8]),
            (None, false)
        );
        assert!(browser.search.as_ref().unwrap().scroll_offset > 0.0);
        assert_eq!(
            render(&mut browser, vec![key(egui::Key::ArrowUp)]),
            (None, false)
        );
        assert_eq!(
            render(&mut browser, vec![key(egui::Key::Enter)]),
            (
                Some(FileBrowserAction::Open(project.root.join("sample-07.txt"))),
                false
            )
        );

        render(&mut browser, vec![key(egui::Key::Escape)]);
        assert!(browser.query.is_empty());
        render(&mut browser, vec![egui::Event::Text(".txt".into())]);
        assert_eq!(
            render(&mut browser, vec![key(egui::Key::Enter)]),
            (
                Some(FileBrowserAction::Open(project.root.join("sample-00.txt"))),
                false
            )
        );
        Ok(())
    }

    #[test]
    fn project_context_menus_target_the_clicked_row_or_project_background() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("sources"))?;
        fs::create_dir(root.path().join(".draft"))?;
        fs::write(root.path().join("notes.txt"), "")?;
        let project = Project::open(root.path())?;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::apply_style(&ctx);
        let mut browser = FileBrowser::default();
        let render = |browser: &mut FileBrowser, events| {
            let mut action = None;
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        pos2(0.0, 0.0),
                        vec2(600.0, 450.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("project").show(ctx, |ui| {
                        action = browser.ui(ui, &project, None, |_| None);
                    });
                },
            );
            (frame, action)
        };
        let bounds = |frame: &egui::FullOutput, label| {
            frame
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("accessibility tree")
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap_or_else(|| panic!("missing widget {label}"))
        };
        let center = |frame: egui::FullOutput, label| {
            let bounds = bounds(&frame, label);
            pos2(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            )
        };
        let click = |browser: &mut FileBrowser, pos, button| {
            let event = |pressed| {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            render(browser, event(true));
            render(browser, event(false)).1
        };
        for (row, item, expected) in [
            (
                Some("notes.txt"),
                "Open in Right Split",
                FileBrowserAction::OpenInRightSplit(project.root.join("notes.txt")),
            ),
            (
                Some("notes.txt"),
                "Local History…",
                FileBrowserAction::LocalHistory(project.root.join("notes.txt")),
            ),
            (
                Some("notes.txt"),
                "Show in File Manager",
                FileBrowserAction::RevealInFileManager(project.root.join("notes.txt")),
            ),
            (
                Some("sources"),
                "New File…",
                FileBrowserAction::Create {
                    parent: project.root.join("sources"),
                    directory: false,
                },
            ),
            (
                Some("sources"),
                "Open Terminal Here",
                FileBrowserAction::OpenTerminal(project.root.join("sources")),
            ),
            (
                None,
                "Refresh Files and Configurations",
                FileBrowserAction::Refresh,
            ),
        ] {
            let frame = render(&mut browser, vec![]).0;
            let pos = row.map_or_else(|| pos2(80.0, 240.0), |label| center(frame, label));
            assert_eq!(
                click(&mut browser, pos, egui::PointerButton::Secondary),
                None
            );
            let frame = render(&mut browser, vec![]).0;
            if row == Some("notes.txt") {
                let first = bounds(&frame, "Open File");
                let last = bounds(&frame, "Move to Trash…");
                assert!(first.height() >= f64::from(theme::CONTROL_HEIGHT));
                assert!(first.y0 > 0.0 && last.y1 < 450.0);
            }
            let menu_item = center(frame, item);
            assert_eq!(
                click(&mut browser, menu_item, egui::PointerButton::Primary),
                Some(expected)
            );
        }
        let notes = center(render(&mut browser, vec![]).0, "notes.txt");
        assert_eq!(
            click(&mut browser, notes, egui::PointerButton::Primary),
            None
        );
        assert_eq!(
            render(
                &mut browser,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT,
                }],
            )
            .1,
            Some(FileBrowserAction::OpenInRightSplit(
                project.root.join("notes.txt")
            ))
        );

        let settle = |browser: &mut FileBrowser| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            render(browser, vec![]);
            while browser.visibility_update.is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "visibility update timed out"
                );
                thread::sleep(std::time::Duration::from_millis(1));
                render(browser, vec![]);
            }
            assert!(
                browser.visibility_error.is_none(),
                "{:?}",
                browser.visibility_error
            );
        };
        let has_draft = |browser: &FileBrowser| {
            browser
                .rows
                .as_ref()
                .unwrap()
                .iter()
                .any(|row| row.entry().is_some_and(|entry| entry.name == ".draft"))
        };
        settle(&mut browser);
        assert!(!has_draft(&browser));
        browser.set_show_hidden(true);
        let draft = center(render(&mut browser, vec![]).0, ".draft");
        click(&mut browser, draft, egui::PointerButton::Secondary);
        let always_show = center(render(&mut browser, vec![]).0, "Always Show Folder");
        click(&mut browser, always_show, egui::PointerButton::Primary);
        settle(&mut browser);
        browser.set_show_hidden(false);
        render(&mut browser, vec![]);
        assert!(has_draft(&browser));

        let mut reopened = FileBrowser::default();
        settle(&mut reopened);
        let draft = center(render(&mut reopened, vec![]).0, ".draft");
        click(&mut reopened, draft, egui::PointerButton::Secondary);
        let restore = center(
            render(&mut reopened, vec![]).0,
            "Use Default Folder Visibility",
        );
        click(&mut reopened, restore, egui::PointerButton::Primary);
        settle(&mut reopened);
        assert!(!has_draft(&reopened));
        assert_eq!(reopened.selected_path(), Some(project.root.as_path()));
        Ok(())
    }

    #[test]
    fn project_tree_selects_expands_and_opens_with_mouse_and_keyboard() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("src"))?;
        for index in 0..18 {
            fs::write(root.path().join(format!("src/file-{index:02}.rs")), "")?;
        }
        let project = Project::open(root.path())?;
        let folder = project.root.join("src");
        let first = folder.join("file-00.rs");
        let last = folder.join("file-17.rs");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::apply_style(&ctx);
        let mut browser = FileBrowser::default();
        let render = |browser: &mut FileBrowser, events| {
            let mut action = None;
            let mut enter_forwarded = false;
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        pos2(0.0, 0.0),
                        vec2(430.0, 150.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("project").show(ctx, |ui| {
                        action = browser.ui(ui, &project, None, |_| None);
                    });
                    enter_forwarded = ctx.input(|input| input.key_pressed(egui::Key::Enter));
                },
            );
            (frame, action, enter_forwarded)
        };
        let row_center = |browser: &mut FileBrowser, label| {
            let bounds = render(browser, vec![])
                .0
                .platform_output
                .accesskit_update
                .expect("accessibility tree")
                .nodes
                .into_iter()
                .find_map(|(_, node)| {
                    (node.label() == Some(label))
                        .then(|| node.bounds())
                        .flatten()
                })
                .unwrap_or_else(|| panic!("missing tree row {label}"));
            pos2(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            )
        };
        let click = |browser: &mut FileBrowser, position| {
            let event = |pressed| {
                vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            render(browser, event(true));
            render(browser, event(false)).1
        };
        let key = |browser: &mut FileBrowser, key| {
            let (_, action, forwarded) = render(
                browser,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(!forwarded);
            action
        };

        let position = row_center(&mut browser, "src");
        assert_eq!(click(&mut browser, position), None);
        assert_eq!(browser.selected.as_deref(), Some(folder.as_path()));
        assert_eq!(browser.creation_parent(&project.root), folder);
        assert!(browser.expanded.is_empty());

        use egui::Key::{ArrowLeft, ArrowRight, End, Enter};
        assert_eq!(key(&mut browser, ArrowRight), None);
        assert!(browser.expanded.contains(&folder));
        assert_eq!(key(&mut browser, ArrowRight), None);
        assert_eq!(browser.selected.as_deref(), Some(first.as_path()));
        assert_eq!(key(&mut browser, End), None);
        assert_eq!(browser.selected.as_deref(), Some(last.as_path()));
        assert!(browser.scroll_offset > 0.0);
        assert_eq!(
            key(&mut browser, Enter),
            Some(FileBrowserAction::Open(last))
        );
        assert_eq!(key(&mut browser, ArrowLeft), None);
        assert_eq!(browser.selected.as_deref(), Some(folder.as_path()));

        let position = row_center(&mut browser, "file-00.rs");
        assert_eq!(click(&mut browser, position), None);
        assert_eq!(
            click(&mut browser, position),
            Some(FileBrowserAction::Open(first.clone()))
        );
        browser.set_open_on_single_click(true);
        let position = row_center(&mut browser, "file-01.rs");
        assert_eq!(
            click(&mut browser, position),
            Some(FileBrowserAction::Open(folder.join("file-01.rs")))
        );
        Ok(())
    }

    #[test]
    fn following_open_files_waits_for_filename_search_to_clear() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("src/nested"))?;
        fs::write(root.path().join("src/nested/app.ts"), "")?;
        let project = Project::open(root.path())?;
        let file = project.root.join("src/nested/app.ts");
        let mut browser = FileBrowser {
            query: "other".into(),
            ..Default::default()
        };
        browser.set_follow_open_file(true);
        let ctx = egui::Context::default();
        let render = |browser: &mut FileBrowser| {
            let _output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::SidePanel::left("project").show(ctx, |ui| {
                    browser.ui(ui, &project, Some(&file), |_| None);
                });
            });
        };
        render(&mut browser);
        assert_eq!(browser.query, "other");
        assert!(browser.expanded.is_empty());

        browser.query.clear();
        render(&mut browser);
        assert_eq!(browser.selected.as_deref(), Some(file.as_path()));
        browser.collapse_all();
        render(&mut browser);
        assert!(browser.expanded.is_empty());
        Ok(())
    }

    #[test]
    fn search_scans_nested_files_with_the_browser_visibility() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let project_root = root.path().canonicalize()?;
        for directory in [
            "src",
            "node_modules",
            ".draft/.work",
            ".draft/.other",
            ".circleci",
        ] {
            fs::create_dir_all(project_root.join(directory))?;
        }
        for file in [
            "src/App.ts",
            "src/.env.local",
            ".env",
            ".gitignore",
            ".dockerignore",
            ".circleci/config.yml",
            "node_modules/Module.ts",
            ".draft/.work/Sketch.ts",
            ".draft/.other/Private.ts",
        ] {
            fs::write(project_root.join(file), "")?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(project_root.join("src"), project_root.join("alias"))?;

        let default = FileVisibility::default();
        FileVisibility::save(&project_root, &project_root.join(".draft/.work"), true)?;
        let forced = FileVisibility::load(&project_root)?;

        for (show_hidden, visibility, sketch) in [
            (false, &default, false),
            (false, &forced, true),
            (true, &forced, true),
        ] {
            let mut names = HashSet::new();
            let mut completed = false;
            scan_files(&project_root, show_hidden, visibility, |update| {
                match update {
                    SearchUpdate::Items(items) => {
                        assert!(
                            items.iter().all(|item| !item
                                .entry
                                .path
                                .starts_with(project_root.join("alias")))
                        );
                        names.extend(items.into_iter().map(|item| item.lowercase_name));
                    }
                    SearchUpdate::Done { limited, skipped } => {
                        assert!(!limited);
                        assert_eq!(skipped, 0);
                        completed = true;
                    }
                }
                true
            });
            assert!(completed);
            for name in [
                "app.ts",
                ".env.local",
                ".env",
                ".gitignore",
                ".dockerignore",
                "config.yml",
            ] {
                assert!(names.contains(name), "missing {name}");
            }
            assert_eq!(names.contains("sketch.ts"), sketch);
            assert_eq!(names.contains("private.ts"), show_hidden);
            assert_eq!(names.contains("module.ts"), show_hidden);
        }
        Ok(())
    }

    #[test]
    fn reveal_expands_ancestors_and_preserves_project_boundaries() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let file = root.join("src/nested/app.ts");
        let mut browser = FileBrowser {
            query: "other".into(),
            ..Default::default()
        };
        browser.reveal(&root, &root.with_file_name("outside").join("main.rs"));
        assert_eq!(browser.query, "other");
        assert!(browser.expanded.is_empty());

        browser.reveal(&root, &file);
        assert!(browser.query.is_empty());
        assert_eq!(browser.reveal.as_deref(), Some(file.as_path()));
        assert_eq!(
            browser.expanded,
            HashSet::from([root.join("src"), root.join("src/nested")])
        );

        browser.collapse_all();
        assert!(browser.expanded.is_empty());
        assert!(browser.reveal.is_none());
        Ok(())
    }
}
