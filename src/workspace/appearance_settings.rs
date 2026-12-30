use super::{navigation_tools, view_appearance::Interface, window_menu::Chrome};
use crate::{
    editor::DisplayPreferences,
    theme::settings::{Scheme, legacy_theme_path},
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, TryRecvError},
    },
};

const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub(crate) theme: Scheme,
    pub(crate) high_contrast: bool,
    pub(super) editor: DisplayPreferences,
    pub(super) editor_font: Option<String>,
    pub(super) chrome: Chrome,
    pub(super) interface: Interface,
    pub(super) zoom: f32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Scheme::default(),
            high_contrast: false,
            editor: DisplayPreferences::default(),
            editor_font: None,
            chrome: Chrome::default(),
            interface: Interface::default(),
            zoom: 1.0,
        }
    }
}

impl Preferences {
    pub(crate) fn apply_launcher_style(&self, ctx: &egui::Context) {
        self.interface.apply_style(ctx, false);
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyWorkspace {
    editor: Option<LegacyEditor>,
    editor_font: Option<String>,
    high_contrast: Option<bool>,
    window_menu: Chrome,
    view_appearance: Interface,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LegacyEditor {
    settings: DisplayPreferences,
}

enum Job {
    Load {
        baseline: Arc<Preferences>,
        result: Receiver<io::Result<Loaded>>,
    },
    Save(Receiver<io::Result<Vec<u8>>>),
}

struct Loaded {
    prefs: Preferences,
    expected: Option<Vec<u8>>,
    migrated: bool,
}

#[derive(Default)]
struct Store {
    path: Option<PathBuf>,
    legacy_projects: Vec<PathBuf>,
    active: Arc<Preferences>,
    expected: Option<Vec<u8>>,
    job: Option<Job>,
    dirty: bool,
    error: Option<String>,
    needs_reload: bool,
    observed_zoom: Option<f32>,
}

type SharedStore = Arc<Mutex<Store>>;

fn store_id() -> egui::Id {
    egui::Id::new("sill-appearance-settings")
}

fn store(ctx: &egui::Context) -> SharedStore {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<SharedStore>(store_id())
            .clone()
    })
}

pub(super) fn storage_directory() -> Option<PathBuf> {
    std::env::var_os("SILL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|directory| directory.join("Sill")))
}

pub(crate) fn init(ctx: &egui::Context, projects: Vec<PathBuf>) {
    install(
        ctx,
        storage_directory().map(|directory| directory.join("appearance.json")),
        projects,
    );
}

pub(super) fn install(ctx: &egui::Context, path: Option<PathBuf>, legacy_projects: Vec<PathBuf>) {
    let mut store = Store {
        path,
        legacy_projects,
        observed_zoom: Some(ctx.zoom_factor()),
        ..Store::default()
    };
    store.reload(ctx);
    ctx.data_mut(|data| data.insert_temp(store_id(), Arc::new(Mutex::new(store))));
}

pub(crate) fn preferences(ctx: &egui::Context) -> Arc<Preferences> {
    let shared = store(ctx);
    let mut store = shared.lock().unwrap();
    store.poll(ctx);
    store.active.clone()
}

pub(super) fn edit(ctx: &egui::Context, update: impl FnOnce(&mut Preferences)) {
    let shared = store(ctx);
    let mut store = shared.lock().unwrap();
    let mut next = (*store.active).clone();
    update(&mut next);
    if next != *store.active {
        store.active = Arc::new(next);
        store.dirty = true;
        store.flush(ctx);
        repaint(ctx);
    }
}

pub(crate) fn observe_zoom(ctx: &egui::Context) {
    let zoom = ctx.zoom_factor();
    let previous = store(ctx).lock().unwrap().observed_zoom.replace(zoom);
    if previous.is_some_and(|previous| previous != zoom) {
        edit(ctx, |prefs| prefs.zoom = zoom);
    }
}

pub(crate) fn persisting(ctx: &egui::Context) -> bool {
    let shared = store(ctx);
    let mut store = shared.lock().unwrap();
    store.poll(ctx);
    store.job.is_some()
}

pub(super) fn status_ui(ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let shared = store(&ctx);
    let (status, error, reload) = {
        let store = shared.lock().unwrap();
        let status = match store.job {
            Some(Job::Load { .. }) => Some("Loading appearance settings…"),
            Some(Job::Save(_)) => Some("Saving appearance settings…"),
            None if store.path.is_none() => Some("Appearance changes apply until you quit Sill."),
            None => None,
        };
        let error = store
            .error
            .as_ref()
            .map(|message| (message.clone(), store.path.clone()));
        (status, error, store.needs_reload)
    };
    if let Some(status) = status {
        ui.weak(status);
    }
    if let Some((error, path)) = error {
        let response = ui.colored_label(ui.visuals().warn_fg_color, error);
        if let Some(path) = path {
            response.on_hover_text(path.display().to_string());
        }
        let label = if reload {
            "Reload Saved Appearance"
        } else {
            "Retry Save"
        };
        if ui.add(crate::theme::quiet_button(label)).clicked() {
            let mut store = shared.lock().unwrap();
            if reload {
                store.reload(&ctx);
            } else {
                store.error = None;
                store.flush(&ctx);
            }
        }
    }
}

impl Store {
    fn reload(&mut self, ctx: &egui::Context) {
        let Some(path) = self.path.clone() else {
            return;
        };
        self.dirty = false;
        self.error = None;
        let projects = self.legacy_projects.clone();
        match background(ctx, move || load(&path, &projects)) {
            Ok(result) => {
                self.job = Some(Job::Load {
                    baseline: self.active.clone(),
                    result,
                })
            }
            Err(error) => self.fail("load", error, true),
        }
    }

    fn flush(&mut self, ctx: &egui::Context) {
        let Some(path) = self.path.clone() else {
            self.dirty = false;
            return;
        };
        if !self.dirty || self.job.is_some() || self.error.is_some() {
            return;
        }
        let prefs = self.active.clone();
        let expected = self.expected.clone();
        match background(ctx, move || save(&path, &prefs, expected.as_deref())) {
            Ok(result) => {
                self.dirty = false;
                self.job = Some(Job::Save(result));
            }
            Err(error) => self.fail("save", error, false),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        match self.job.take() {
            Some(Job::Load { baseline, result }) => match receive(&result) {
                None => self.job = Some(Job::Load { baseline, result }),
                Some(Ok(mut loaded)) => {
                    // Preserve settings changed while the file was being read.
                    if self.dirty {
                        let current = &self.active;
                        macro_rules! keep_changes {
                            ($($field:ident),+) => {
                                $(if current.$field != baseline.$field {
                                    loaded.prefs.$field = current.$field.to_owned();
                                })+
                            };
                        }
                        keep_changes!(
                            theme,
                            editor,
                            editor_font,
                            chrome,
                            interface,
                            high_contrast,
                            zoom
                        );
                    }
                    self.dirty |= loaded.migrated;
                    self.expected = loaded.expected;
                    self.active = Arc::new(loaded.prefs);
                    self.needs_reload = false;
                    self.observed_zoom = Some(ctx.zoom_factor());
                    ctx.set_zoom_factor(self.active.zoom);
                    repaint(ctx);
                }
                Some(Err(error)) => self.fail("load", error, true),
            },
            Some(Job::Save(result)) => match receive(&result) {
                None => self.job = Some(Job::Save(result)),
                Some(Ok(bytes)) => self.expected = Some(bytes),
                Some(Err(error)) => {
                    self.dirty = true;
                    let conflict = error.kind() == io::ErrorKind::AlreadyExists;
                    self.fail("save", error, conflict);
                }
            },
            None => {}
        }
        self.flush(ctx);
    }

    fn fail(&mut self, operation: &str, error: io::Error, needs_reload: bool) {
        self.error = Some(format!("Couldn’t {operation} appearance settings. {error}"));
        self.needs_reload = needs_reload;
    }
}

fn repaint(ctx: &egui::Context) {
    crate::app::repaint_projects(ctx);
    ctx.request_repaint_of(egui::ViewportId::ROOT);
    ctx.request_repaint();
}

pub(super) fn background<T: Send + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<Receiver<io::Result<T>>> {
    let (send, receive) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("sill-appearance".into())
        .spawn(move || {
            let _ = send.send(work());
            repaint(&ctx);
        })?;
    Ok(receive)
}

pub(super) fn receive<T>(receiver: &Receiver<io::Result<T>>) -> Option<io::Result<T>> {
    match receiver.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Disconnected) => {
            Some(Err(io::Error::other("The background task ended.")))
        }
        Err(TryRecvError::Empty) => None,
    }
}

pub(super) fn parse_export(text: &str) -> Result<Preferences, String> {
    if text.len() as u64 > MAX_BYTES {
        return Err("Appearance settings exceed 64 KiB.".into());
    }
    let data: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if !["theme", "interface", "editor", "chrome", "zoom"]
        .iter()
        .all(|key| data.get(*key).is_some())
    {
        return Err("Paste a complete appearance export from Sill.".into());
    }
    let mut prefs: Preferences = serde_json::from_value(data).map_err(|e| e.to_string())?;
    prefs.editor.validate();
    prefs.zoom = prefs.zoom.clamp(0.75, 1.6);
    Ok(prefs)
}

fn load(path: &Path, projects: &[PathBuf]) -> io::Result<Loaded> {
    let expected = read(path)?;
    let (mut prefs, migrated) = match &expected {
        Some(bytes) => (serde_json::from_slice(bytes)?, false),
        None => migrate(path.parent().unwrap(), projects)
            .map_or_else(|| (Preferences::default(), false), |prefs| (prefs, true)),
    };
    prefs.editor.validate();
    prefs.zoom = prefs.zoom.clamp(0.2, 5.0);
    Ok(Loaded {
        prefs,
        expected,
        migrated,
    })
}

fn migrate(directory: &Path, projects: &[PathBuf]) -> Option<Preferences> {
    projects.iter().find_map(|project| {
        let root = project.canonicalize().unwrap_or_else(|_| project.clone());
        let theme = read(&legacy_theme_path(directory, &root))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let workspace: Option<LegacyWorkspace> =
            navigation_tools::read_state_bytes(&navigation_tools::state_path(directory, &root))
                .ok()
                .flatten()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let workspace = workspace.unwrap_or_default();
        let editor = workspace.editor.unwrap_or_default().settings;
        if theme.is_none()
            && workspace.high_contrast.is_none()
            && workspace.editor_font.is_none()
            && editor == DisplayPreferences::default()
            && workspace.window_menu == Chrome::default()
            && workspace.view_appearance == Interface::default()
        {
            return None;
        }
        Some(Preferences {
            theme: theme.unwrap_or_default(),
            editor,
            editor_font: workspace.editor_font,
            high_contrast: workspace.high_contrast.unwrap_or_default(),
            chrome: workspace.window_menu,
            interface: workspace.view_appearance,
            ..Preferences::default()
        })
    })
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The appearance file must be a regular file no larger than 64 KiB.",
        ));
    }
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The appearance file is too large.",
        ));
    }
    Ok(Some(bytes))
}

fn save(path: &Path, prefs: &Preferences, expected: Option<&[u8]>) -> io::Result<Vec<u8>> {
    let directory = path.parent().unwrap();
    fs::create_dir_all(directory)?;
    let bytes = serde_json::to_vec_pretty(prefs)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    pending.write_all(&bytes)?;
    pending.as_file().sync_all()?;
    if read(path)?.as_deref() != expected {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "The appearance file changed on disk. Reload saved appearance to use the file on disk.",
        ));
    }
    if expected.is_some() {
        pending.persist(path)?;
    } else {
        pending.persist_noclobber(path)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn imports_complete_appearance_and_bounds_editor_settings() {
        let mut data = serde_json::to_value(Preferences::default()).unwrap();
        data["zoom"] = json!(30);
        data["editor"]["font_size"] = json!(200);
        let prefs = parse_export(&data.to_string()).unwrap();
        assert_eq!(prefs.zoom, 1.6);
        assert!(prefs.editor.font_size < 200.);
        assert!(parse_export("{}").is_err());
        assert!(parse_export(&" ".repeat(65537)).is_err());
    }

    #[test]
    fn migrates_legacy_appearance_and_prefers_the_saved_global_value() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("legacy-project");
        fs::create_dir(&root)?;
        let root = root.canonicalize()?;
        let path = directory.path().join("appearance.json");
        let theme = legacy_theme_path(directory.path(), &root);
        let state = navigation_tools::state_path(directory.path(), &root);
        fs::create_dir_all(theme.parent().unwrap())?;
        fs::create_dir_all(state.parent().unwrap())?;
        let scheme = json!({"preset": "tokyo_night", "colors": {"background": "#102030"}});
        fs::write(&theme, serde_json::to_vec(&scheme)?)?;
        let legacy = json!({
            "editor": {"settings": {"font_size": 18.0, "soft_wrap": true, "appearance": {"tabs": false}}},
            "editor_font": "Hack (bundled)",
            "high_contrast": true,
            "window_menu": {"toolbar": false, "layouts": {"example": {"project": false}}},
            "view_appearance": {"compact": true, "rust_linter": "clippy"}
        });
        fs::write(&state, serde_json::to_vec(&legacy)?)?;

        let loaded = load(&path, std::slice::from_ref(&root))?;
        assert!(loaded.migrated);
        let saved = serde_json::to_value(&loaded.prefs)?;
        assert_eq!(saved["theme"], scheme);
        assert_eq!(saved["editor"]["font_size"], 18.0);
        assert_eq!(saved["editor"]["soft_wrap"], true);
        assert_eq!(saved["editor"]["appearance"]["tabs"], false);
        assert_eq!(saved["editor_font"], "Hack (bundled)");
        assert_eq!(saved["high_contrast"], true);
        assert_eq!(saved["chrome"]["toolbar"], false);
        assert_eq!(saved["interface"]["compact"], true);
        assert!(saved["chrome"].get("layouts").is_none());
        assert!(saved["interface"].get("rust_linter").is_none());

        let mut prefs = loaded.prefs;
        prefs.editor.font_size = 20.0;
        prefs.zoom = 1.25;
        save(&path, &prefs, None)?;
        let reloaded = load(&path, &[root])?;
        assert!(!reloaded.migrated);
        assert_eq!(reloaded.prefs.editor.font_size, 20.0);
        assert_eq!(reloaded.prefs.zoom, 1.25);
        assert_eq!(fs::read(&state)?, serde_json::to_vec(&legacy)?);
        Ok(())
    }

    #[test]
    fn a_stale_save_leaves_the_external_appearance_intact() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("appearance.json");
        let original = save(&path, &Preferences::default(), None)?;
        let external = Preferences {
            high_contrast: true,
            ..Preferences::default()
        };
        let latest = save(&path, &external, Some(&original))?;
        let error = save(&path, &Preferences::default(), Some(&original)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(read(&path)?.as_deref(), Some(latest.as_slice()));
        Ok(())
    }
}
