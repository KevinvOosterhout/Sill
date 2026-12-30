use super::{Action, Entry, MENUS, Workspace, WorkspaceAction, commands};
use crate::{
    intelligence::{Action as CodeAction, ActionSection},
    workspace::search_tools::parse_shortcut,
};
use eframe::egui::{self, Key, ViewportId};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSEvent,
    NSEventModifierFlags as Flags, NSMenu, NSMenuDelegate, NSMenuItem,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, ns_string};
use std::{
    cell::{Cell, OnceCell, RefCell},
    time::{Duration, Instant},
};

thread_local! {
    // AppKit keeps menu delegates and action targets weakly.
    static MENU: OnceCell<Retained<MenuTarget>> = const { OnceCell::new() };
}

#[derive(Clone, Copy)]
pub(crate) enum AppAction {
    Open,
    Quit,
}

#[derive(Clone, Copy)]
enum Command {
    Workspace(&'static str, &'static str, WorkspaceAction),
    Problems,
    InlayHints,
    RestartServers,
    LanguageStatus,
}

impl Command {
    fn from_catalog(name: &'static str) -> Self {
        let (shortcut, action) = commands()[name];
        let shortcut = match action {
            WorkspaceAction::Menu(Action::OpenProjects) => "Cmd+O",
            WorkspaceAction::Menu(Action::CloseProject) => "Cmd+Shift+W",
            _ => shortcut,
        };
        Self::Workspace(name, shortcut, action)
    }

    fn enabled(self, workspace: &Workspace) -> bool {
        match self {
            Self::Workspace(_, _, action) => workspace.action_enabled(action),
            Self::LanguageStatus => false,
            _ => true,
        }
    }

    fn checked(self, workspace: &Workspace) -> bool {
        match self {
            Self::Workspace(_, _, WorkspaceAction::ViewAppearance(action)) => {
                workspace.view_appearance_checked(action)
            }
            Self::InlayHints => workspace.intelligence.inlay_hints(),
            _ => false,
        }
    }

    fn opens_projects(self) -> bool {
        matches!(
            self,
            Self::Workspace(_, _, WorkspaceAction::Menu(Action::OpenProjects))
        )
    }
}

#[derive(Default)]
struct ItemState {
    enabled: bool,
    checked: bool,
    shortcut: String,
}

impl ItemState {
    fn refresh(&mut self, workspace: &Workspace, command: Command, active: bool) {
        self.enabled = active && command.enabled(workspace);
        self.checked = command.checked(workspace);
        if let Command::Workspace(name, default, _) = command {
            self.shortcut = workspace.keymap.shortcut_label(name, default);
        }
    }
}

struct WorkspaceState {
    viewport: ViewportId,
    window: isize,
    active: bool,
    refreshed: Instant,
    items: Vec<ItemState>,
    language_status: String,
}

#[derive(Clone, Copy)]
struct Selection {
    viewport: ViewportId,
    window: isize,
    command: Command,
}

struct MenuState {
    ctx: egui::Context,
    commands: RefCell<Vec<Command>>,
    workspace: RefCell<Option<WorkspaceState>>,
    selection: Cell<Option<Selection>>,
    app_action: Cell<Option<AppAction>>,
}

define_class!(
    #[unsafe(super(NSMenu))]
    #[thread_kind = MainThreadOnly]
    struct MainMenu;

    impl MainMenu {
        // Workspace shortcuts run through the editor's keymap, including text
        // fields, terminal input, chord prefixes, and context-specific bindings.
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            self.itemAtIndex(0)
                .and_then(|item| item.submenu())
                .is_some_and(|app_menu| app_menu.performKeyEquivalent(event))
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuState]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    unsafe impl NSMenuDelegate for MenuTarget {
        #[allow(non_snake_case)]
        #[unsafe(method(menuNeedsUpdate:))]
        fn menuNeedsUpdate(&self, menu: &NSMenu) {
            let state = self.ivars();
            let workspace = state.workspace.borrow();
            let window = key_window(self.mtm());
            let workspace = workspace.as_ref().filter(|workspace| Some(workspace.window) == window);
            let commands = state.commands.borrow();
            for item in menu.itemArray().iter() {
                if item.action() != Some(sel!(sillSelectMenuItem:)) {
                    continue;
                }
                let index = item.tag() as usize;
                let Some(command) = commands.get(index).copied() else {
                    continue;
                };
                if matches!(command, Command::LanguageStatus) {
                    let status = workspace.map_or("Code intelligence", |workspace| {
                        workspace.language_status.as_str()
                    });
                    item.setTitle(&NSString::from_str(status));
                    item.setHidden(status == "Code intelligence");
                    continue;
                }
                let row = workspace.and_then(|workspace| workspace.items.get(index));
                let enabled = workspace.map_or_else(
                    || command.opens_projects(),
                    |workspace| workspace.active && row.is_some_and(|row| row.enabled),
                );
                item.setEnabled(enabled);
                item.setState(if row.is_some_and(|row| row.checked) {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                let shortcut = row.map_or(
                    if command.opens_projects() { "Cmd+O" } else { "" },
                    |row| row.shortcut.as_str(),
                );
                set_shortcut(&item, shortcut);
            }
        }
    }

    impl MenuTarget {
        #[unsafe(method(sillSelectMenuItem:))]
        fn select_item(&self, item: &NSMenuItem) {
            let state = self.ivars();
            if !item.isEnabled() {
                return;
            }
            let Some(command) = state.commands.borrow().get(item.tag() as usize).copied() else {
                return;
            };
            let window = key_window(self.mtm());
            let workspace = state.workspace.borrow();
            if let Some(workspace) = workspace.as_ref().filter(|workspace| Some(workspace.window) == window) {
                if workspace.active {
                    state.selection.set(Some(Selection {
                        viewport: workspace.viewport,
                        window: workspace.window,
                        command,
                    }));
                    state.ctx.request_repaint_of(workspace.viewport);
                }
            } else if command.opens_projects() {
                self.request_app_action(AppAction::Open);
            }
        }

        #[unsafe(method(sillQuit:))]
        fn quit(&self, _item: &NSMenuItem) {
            self.request_app_action(AppAction::Quit);
        }
    }
);

impl MenuTarget {
    fn request_app_action(&self, action: AppAction) {
        let state = self.ivars();
        state.app_action.set(Some(action));
        state.ctx.request_repaint_of(ViewportId::ROOT);
        if let Some(workspace) = state.workspace.borrow().as_ref() {
            state.ctx.request_repaint_of(workspace.viewport);
        }
    }

    fn add_command(&self, menu: &NSMenu, label: &str, command: Command) {
        let item = menu_item(self.mtm(), label, Some(sel!(sillSelectMenuItem:)), "");
        {
            let mut commands = self.ivars().commands.borrow_mut();
            item.setTag(commands.len() as isize);
            commands.push(command);
        }
        item.setEnabled(false);
        // The menu target is retained for the lifetime of the app.
        unsafe { item.setTarget(Some(self)) };
        menu.addItem(&item);
    }

    fn populate(&self, menu: &NSMenu, entries: &[Entry]) {
        for &entry in entries {
            match entry {
                Entry::Command(_, "Quit" | "Toggle Main Menu" | "Preferences…") => {}
                Entry::Command(label, name) => {
                    self.add_command(menu, label, Command::from_catalog(name));
                }
                Entry::Submenu(label, entries) => {
                    let submenu = add_submenu(menu, label);
                    self.setup_submenu(&submenu);
                    self.populate(&submenu, entries);
                }
                Entry::Separator => add_separator(menu),
                Entry::LanguageServer => self.add_language_menu(menu),
            }
        }
        if let Some(item) = menu.itemArray().lastObject()
            && item.isSeparatorItem()
        {
            menu.removeItem(&item);
        }
    }

    fn setup_submenu(&self, menu: &NSMenu) {
        menu.setAutoenablesItems(false);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
    }

    fn add_language_menu(&self, menu: &NSMenu) {
        let submenu = add_submenu(menu, "Language Server");
        self.setup_submenu(&submenu);
        self.add_command(&submenu, "Code intelligence", Command::LanguageStatus);
        for (section, label) in [
            (ActionSection::Common, ""),
            (ActionSection::Navigation, "Navigation"),
            (ActionSection::Usages, "Usages and Selection"),
            (ActionSection::Refactor, "Refactoring"),
        ] {
            let group = if label.is_empty() {
                Retained::clone(&submenu)
            } else {
                let group = add_submenu(&submenu, label);
                self.setup_submenu(&group);
                group
            };
            for (name, shortcut, action) in CodeAction::ITEMS {
                if action.section() == section {
                    self.add_command(
                        &group,
                        name,
                        Command::Workspace(name, shortcut, WorkspaceAction::Code(action)),
                    );
                }
            }
        }
        add_separator(&submenu);
        self.add_command(&submenu, "Problems", Command::Problems);
        self.add_command(&submenu, "Show inlay hints", Command::InlayHints);
        self.add_command(
            &submenu,
            "Restart Language Servers",
            Command::RestartServers,
        );
        if let Some(path) = crate::lsp::languages::settings_path() {
            let settings = menu_item(self.mtm(), "Language server settings", None, "");
            settings.setTag(-1);
            settings.setEnabled(false);
            settings.setToolTip(Some(&NSString::from_str(&path.to_string_lossy())));
            submenu.addItem(&settings);
        }
    }
}

pub(crate) fn install(ctx: &egui::Context) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    MENU.with(|slot| {
        if slot.get().is_some() {
            return;
        }
        let target = slot.get_or_init(|| {
            let target = MenuTarget::alloc(mtm).set_ivars(MenuState {
                ctx: ctx.clone(),
                commands: RefCell::default(),
                workspace: RefCell::default(),
                selection: Cell::default(),
                app_action: Cell::default(),
            });
            // Initialize the superclass of the two AppKit subclasses on its main thread.
            unsafe { msg_send![super(target), init] }
        });
        let app = NSApplication::sharedApplication(mtm);
        let menu: Retained<MainMenu> = unsafe { msg_send![MainMenu::alloc(mtm), init] };
        let app_menu = add_submenu(&menu, "Sill");
        app_menu.addItem(&menu_item(
            mtm,
            "About Sill",
            Some(sel!(orderFrontStandardAboutPanel:)),
            "",
        ));
        add_separator(&app_menu);
        target.setup_submenu(&app_menu);
        target.add_command(
            &app_menu,
            "Preferences…",
            Command::from_catalog("Preferences…"),
        );
        add_separator(&app_menu);
        let services = add_submenu(&app_menu, "Services");
        app.setServicesMenu(Some(&services));
        add_separator(&app_menu);
        app_menu.addItem(&menu_item(mtm, "Hide Sill", Some(sel!(hide:)), "h"));
        let hide = menu_item(mtm, "Hide Others", Some(sel!(hideOtherApplications:)), "h");
        hide.setKeyEquivalentModifierMask(Flags::Command | Flags::Option);
        app_menu.addItem(&hide);
        app_menu.addItem(&menu_item(
            mtm,
            "Show All",
            Some(sel!(unhideAllApplications:)),
            "",
        ));
        add_separator(&app_menu);
        let quit = menu_item(mtm, "Quit Sill", Some(sel!(sillQuit:)), "q");
        unsafe { quit.setTarget(Some(target)) };
        app_menu.addItem(&quit);

        for group in MENUS {
            let submenu = add_submenu(&menu, group.label);
            target.setup_submenu(&submenu);
            target.populate(&submenu, group.entries);
            if group.label == "Help" {
                app.setHelpMenu(Some(&submenu));
            }
        }
        app.setMainMenu(Some(&menu));
    });
}

pub(crate) fn installed() -> bool {
    MENU.with(|slot| slot.get().is_some())
}

pub(crate) fn take_app_action() -> Option<AppAction> {
    MENU.with(|slot| slot.get()?.ivars().app_action.take())
}

fn key_window(mtm: MainThreadMarker) -> Option<isize> {
    NSApplication::sharedApplication(mtm)
        .keyWindow()
        .map(|window| window.windowNumber())
}

impl Workspace {
    pub(in crate::workspace) fn sync_native_menu(&self, ctx: &egui::Context) {
        MENU.with(|slot| {
            let Some(target) = slot.get() else {
                return;
            };
            let Some(window) = self.window_controls.window_number() else {
                return;
            };
            if key_window(target.mtm()) != Some(window) {
                return;
            }
            let menu = target.ivars();
            let mut workspace = menu.workspace.borrow_mut();
            let viewport = ctx.viewport_id();
            let active = self.workspace_actions_available() && !self.search.open;
            let now = Instant::now();
            // Coalesce state checks while typing and during tool output updates.
            const REFRESH_INTERVAL: Duration = Duration::from_millis(80);
            if let Some(previous) = workspace.as_ref()
                && previous.viewport == viewport
                && previous.window == window
                && previous.active == active
                && let Some(delay) = REFRESH_INTERVAL.checked_sub(now - previous.refreshed)
            {
                ctx.request_repaint_after(delay);
                return;
            }
            let mut items = workspace.take().map_or_else(Vec::new, |state| state.items);
            let commands = menu.commands.borrow();
            items.resize_with(commands.len(), ItemState::default);
            for (row, &command) in items.iter_mut().zip(commands.iter()) {
                row.refresh(self, command, active);
            }
            *workspace = Some(WorkspaceState {
                viewport,
                window,
                active,
                refreshed: now,
                items,
                language_status: self.intelligence.menu_status(&self.editor),
            });
        });
    }

    pub(in crate::workspace) fn run_native_menu_selection(
        &mut self,
        ctx: &egui::Context,
        active: bool,
    ) {
        let selection = MENU.with(|slot| {
            let target = slot.get()?;
            let selection = target.ivars().selection.get()?;
            if selection.viewport != ctx.viewport_id() {
                return None;
            }
            target.ivars().selection.take();
            (self.window_controls.window_number() == Some(selection.window)
                && key_window(target.mtm()) == Some(selection.window))
            .then_some(selection.command)
        });
        if let Some(command) = selection
            && active
            && command.enabled(self)
        {
            match command {
                Command::Workspace(name, shortcut, action) => {
                    self.run_labeled_menu_command(name, shortcut, action, ctx);
                }
                Command::Problems => self.intelligence.show_problems(),
                Command::InlayHints => self.intelligence.toggle_inlay_hints(),
                Command::RestartServers => self.intelligence.restart_servers(),
                Command::LanguageStatus => {}
            }
            self.sync_code_dock();
            ctx.request_repaint();
        }
    }
}

fn menu_item(
    mtm: MainThreadMarker,
    label: &str,
    action: Option<Sel>,
    key: &str,
) -> Retained<NSMenuItem> {
    // All selectors are AppKit actions or MenuTarget methods accepting the item as sender.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(label),
            action,
            &NSString::from_str(key),
        )
    }
}

fn add_submenu(menu: &NSMenu, label: &str) -> Retained<NSMenu> {
    let mtm = MainThreadMarker::from(menu);
    let submenu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(label));
    let item = menu_item(mtm, label, None, "");
    item.setTag(-1);
    item.setSubmenu(Some(&submenu));
    menu.addItem(&item);
    submenu
}

fn add_separator(menu: &NSMenu) {
    if let Some(last) = menu.itemArray().lastObject()
        && !last.isSeparatorItem()
    {
        let separator = NSMenuItem::separatorItem(MainThreadMarker::from(menu));
        separator.setTag(-1);
        menu.addItem(&separator);
    }
}

fn set_shortcut(item: &NSMenuItem, label: &str) {
    let keys = label.split(" / ").next().unwrap_or_default();
    let first = keys.split(" | ").next().unwrap_or_default();
    let equivalent = key_equivalent(first);
    if let Some((key, modifiers)) = equivalent {
        item.setKeyEquivalent(&NSString::from_str(&key.to_string()));
        item.setKeyEquivalentModifierMask(modifiers);
    } else {
        item.setKeyEquivalent(ns_string!(""));
    }
    item.setToolTip(
        (!label.is_empty() && (label != first || equivalent.is_none()))
            .then(|| NSString::from_str(label))
            .as_deref(),
    );
}

fn key_equivalent(label: &str) -> Option<(char, Flags)> {
    use objc2_app_kit::{
        NSDeleteFunctionKey, NSDownArrowFunctionKey, NSEndFunctionKey, NSF1FunctionKey,
        NSHomeFunctionKey, NSInsertFunctionKey, NSLeftArrowFunctionKey, NSPageDownFunctionKey,
        NSPageUpFunctionKey, NSRightArrowFunctionKey, NSUpArrowFunctionKey,
    };
    let shortcut = parse_shortcut(label)?;
    let modifiers = shortcut.modifiers;
    let mut flags = Flags::empty();
    for (pressed, flag) in [
        (modifiers.mac_cmd, Flags::Command),
        (modifiers.ctrl, Flags::Control),
        (modifiers.alt, Flags::Option),
        (modifiers.shift, Flags::Shift),
    ] {
        if pressed {
            flags |= flag;
        }
    }
    let key = shortcut.logical_key;
    let character = match key {
        Key::ArrowUp => char::from_u32(NSUpArrowFunctionKey)?,
        Key::ArrowDown => char::from_u32(NSDownArrowFunctionKey)?,
        Key::ArrowLeft => char::from_u32(NSLeftArrowFunctionKey)?,
        Key::ArrowRight => char::from_u32(NSRightArrowFunctionKey)?,
        Key::Home => char::from_u32(NSHomeFunctionKey)?,
        Key::End => char::from_u32(NSEndFunctionKey)?,
        Key::PageUp => char::from_u32(NSPageUpFunctionKey)?,
        Key::PageDown => char::from_u32(NSPageDownFunctionKey)?,
        Key::Insert => char::from_u32(NSInsertFunctionKey)?,
        Key::Delete => char::from_u32(NSDeleteFunctionKey)?,
        Key::Backspace => '\u{8}',
        Key::Escape => '\u{1b}',
        Key::Enter => '\r',
        Key::Tab => '\t',
        Key::Space => ' ',
        _ => {
            let name = key.symbol_or_name();
            if name.len() == 1 {
                name.as_bytes()[0].to_ascii_lowercase().into()
            } else {
                let function: u32 = name.strip_prefix('F')?.parse().ok()?;
                char::from_u32(NSF1FunctionKey + function - 1)?
            }
        }
    };
    Some((character, flags))
}
