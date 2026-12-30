use crate::{
    editor::{DEFAULT_FONT_SIZE, MAX_FONT_SIZE, MIN_FONT_SIZE},
    theme::{self, EditorPalette, dialog},
};
use eframe::egui::{self, FontData, FontFamily, FontId, RichText};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};
use ttf_parser::{Face, fonts_in_collection, name_id};

const MAX_FONT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SCAN_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SCAN_ENTRIES: usize = 8_192;
const MAX_FAMILIES: usize = 512;
const BUNDLED_HACK: &str = "Hack (bundled)";

type Catalog = BTreeMap<String, FontFace>;
type FontResult<T> = Result<T, String>;

struct FontFace {
    path: PathBuf,
    index: u32,
    weight_distance: u16,
}

#[derive(Clone, Default)]
struct Selection {
    family: Option<String>,
    data: Option<Arc<FontData>>,
    error: Option<String>,
}

impl Selection {
    fn new(family: Option<String>) -> Self {
        Self {
            family,
            ..Self::default()
        }
    }

    fn unresolved(&self) -> Option<&str> {
        self.family
            .as_deref()
            .filter(|_| self.data.is_none() && self.error.is_none())
    }
}

struct Draft {
    selection: Selection,
    size: f32,
}

enum Job {
    Scan(Receiver<FontResult<Catalog>>),
    Load(String, Receiver<FontResult<Arc<FontData>>>),
}

pub(super) struct Settings {
    active: Selection,
    draft: Option<Draft>,
    catalog: Option<FontResult<Catalog>>,
    job: Option<Job>,
    active_slot: Arc<str>,
    preview_slot: Arc<str>,
}

impl Settings {
    pub(super) fn new(viewport: egui::ViewportId) -> Self {
        Self {
            active: Selection::default(),
            draft: None,
            catalog: None,
            job: None,
            active_slot: format!("sill-editor-font-{:016x}", viewport.0.value()).into(),
            preview_slot: format!("sill-editor-font-preview-{:016x}", viewport.0.value()).into(),
        }
    }

    pub(super) fn preference(&self) -> Option<String> {
        self.active.family.clone()
    }

    pub(super) fn sync(&mut self, family: Option<&str>, previous_size: f32, size: f32) {
        if self.active.family.as_deref() != family {
            let previous =
                std::mem::replace(&mut self.active, Selection::new(family.map(str::to_owned)));
            if let Some(draft) = &mut self.draft
                && draft.selection.family == previous.family
            {
                draft.selection = self.active.clone();
            }
        }
        if let Some(draft) = &mut self.draft
            && draft.size == previous_size
        {
            draft.size = size;
        }
    }

    pub(super) fn open(&mut self, size: f32) {
        self.draft.get_or_insert_with(|| Draft {
            selection: self.active.clone(),
            size,
        });
    }

    pub(super) fn is_open(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn active_family(&self, ctx: &egui::Context) -> Option<FontFamily> {
        self.active.data.as_ref().and_then(|data| {
            registered(ctx, &self.active_slot, data)
                .then(|| FontFamily::Name(self.active_slot.clone()))
        })
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        let previous_error = self.active.error.is_some();
        if let Some(job) = self.job.take() {
            match job {
                Job::Scan(receive) => match poll(&receive) {
                    Some(result) => self.catalog = Some(result),
                    None => self.job = Some(Job::Scan(receive)),
                },
                Job::Load(family, receive) => match poll(&receive) {
                    Some(result) => self.set_result(&family, result),
                    None => self.job = Some(Job::Load(family, receive)),
                },
            }
        }
        if self.job.is_none() {
            let needed = self.active.unresolved().or_else(|| {
                self.draft
                    .as_ref()
                    .and_then(|draft| draft.selection.unresolved())
            });
            if let Some(family) = needed {
                let family = family.to_owned();
                if family == BUNDLED_HACK {
                    let data =
                        ctx.fonts(|fonts| fonts.definitions().font_data.get("Hack").cloned());
                    self.set_result(
                        &family,
                        data.ok_or_else(|| "The bundled Hack font is unavailable.".into()),
                    );
                } else if let Some(catalog) = &self.catalog {
                    match load_from_catalog(catalog, &family) {
                        Ok(job) => self.job = Some(job),
                        Err(error) => self.set_result(&family, Err(error)),
                    }
                }
            }
            if self.job.is_none()
                && self.catalog.is_none()
                && (self.is_open() || self.active.unresolved().is_some())
            {
                match background(|| Ok(scan_fonts(font_directories()))) {
                    Ok(receive) => self.job = Some(Job::Scan(receive)),
                    Err(error) => {
                        self.catalog = Some(Err(error));
                        ctx.request_repaint();
                    }
                }
            }
        }
        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        self.sync_fonts(ctx);
        if previous_error {
            None
        } else {
            self.active.error.clone()
        }
    }

    fn set_result(&mut self, family: &str, result: FontResult<Arc<FontData>>) {
        let preview = self.draft.iter_mut().map(|draft| &mut draft.selection);
        for selection in std::iter::once(&mut self.active).chain(preview) {
            if selection.unresolved() == Some(family) {
                match &result {
                    Ok(data) => selection.data = Some(data.clone()),
                    Err(error) => selection.error = Some(error.clone()),
                }
            }
        }
    }

    fn preview_data(&self) -> Option<&Arc<FontData>> {
        self.draft.as_ref()?.selection.data.as_ref().filter(|data| {
            !self
                .active
                .data
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, data))
        })
    }

    fn sync_fonts(&self, ctx: &egui::Context) {
        update_slots(
            ctx,
            [
                (&self.active_slot, self.active.data.as_ref()),
                (&self.preview_slot, self.preview_data()),
            ],
        );
    }

    pub(super) fn release(&self, ctx: &egui::Context) {
        update_slots(ctx, [(&self.active_slot, None), (&self.preview_slot, None)]);
    }

    pub(super) fn close(&mut self, ctx: &egui::Context) {
        self.draft = None;
        self.sync_fonts(ctx);
    }

    pub(super) fn settings_ui(&mut self, ui: &mut egui::Ui, palette: EditorPalette) -> Option<f32> {
        let ctx = ui.ctx().clone();
        let preview_slot = if self.preview_data().is_some() {
            &self.preview_slot
        } else {
            &self.active_slot
        };
        let draft = self.draft.as_mut()?;
        let mut choice = draft.selection.family.clone();
        let family_label = ui.label("Font family");
        egui::ComboBox::from_id_salt("editor font family")
            .selected_text(choice.as_deref().unwrap_or("JetBrains Mono (default)"))
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut choice, None, "JetBrains Mono (default)");
                ui.selectable_value(&mut choice, Some(BUNDLED_HACK.into()), BUNDLED_HACK);
                if let Some(Ok(catalog)) = &self.catalog {
                    for family in catalog.keys() {
                        let selected = choice.as_ref() == Some(family);
                        if ui
                            .add(egui::Button::selectable(selected, family).truncate())
                            .clicked()
                        {
                            choice = Some(family.clone());
                        }
                    }
                }
            })
            .response
            .labelled_by(family_label.id);
        ui.horizontal(|ui| {
            let size_label = ui.label("Size");
            ui.add(
                egui::DragValue::new(&mut draft.size)
                    .range(MIN_FONT_SIZE..=MAX_FONT_SIZE)
                    .speed(0.25)
                    .suffix(" pt"),
            )
            .labelled_by(size_label.id);
            if ui.add(theme::quiet_button("Restore Defaults")).clicked() {
                choice = None;
                draft.size = DEFAULT_FONT_SIZE;
            }
        });
        let selection = &draft.selection;
        let family = if choice != selection.family {
            None
        } else if choice.is_none() {
            Some(FontFamily::Monospace)
        } else {
            selection.data.as_ref().and_then(|data| {
                registered(&ctx, preview_slot, data).then(|| FontFamily::Name(preview_slot.clone()))
            })
        };
        egui::Frame::new()
            .fill(palette.background)
            .stroke(egui::Stroke::new(1.0_f32, palette.border))
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(102.0);
                if let Some(family) = &family {
                    ui.label(
                        RichText::new("fn greet() {\n    println!(\"Hello, 0O 1lI!\");\n}")
                            .font(FontId::new(draft.size, family.clone()))
                            .color(palette.text),
                    );
                } else if let Some(error) = &selection.error {
                    ui.colored_label(palette.error, error);
                } else {
                    ui.label("Loading font preview…");
                }
            });
        match &self.catalog {
            None => {
                ui.label("Finding installed fonts…");
            }
            Some(Err(error)) => {
                ui.colored_label(palette.error, error);
            }
            Some(Ok(_)) => {}
        }
        let reload = ui
            .add_enabled(self.job.is_none(), theme::quiet_button("Reload Fonts"))
            .clicked();
        let apply = dialog::footer(ui, |ui| {
            theme::primary_action(ui, choice.is_none() || family.is_some(), "Apply").clicked()
        });
        if reload {
            self.catalog = None;
            self.active.error = None;
            draft.selection.error = None;
        }
        if choice != draft.selection.family {
            draft.selection = if choice == self.active.family {
                self.active.clone()
            } else {
                Selection::new(choice)
            };
            ctx.request_repaint();
        }
        let size = if apply {
            let draft = self.draft.take().unwrap();
            self.active = draft.selection;
            Some(draft.size)
        } else {
            None
        };
        self.sync_fonts(&ctx);
        if reload {
            ctx.request_repaint();
        }
        size
    }
}

fn registered(ctx: &egui::Context, slot: &str, data: &Arc<FontData>) -> bool {
    ctx.fonts(|fonts| {
        fonts
            .definitions()
            .font_data
            .get(slot)
            .is_some_and(|current| Arc::ptr_eq(current, data))
    })
}

fn update_slots(ctx: &egui::Context, slots: [(&Arc<str>, Option<&Arc<FontData>>); 2]) {
    let definitions = ctx.fonts(|fonts| {
        let current = fonts.definitions();
        let changed = slots.iter().any(|(slot, desired)| {
            match (current.font_data.get(slot.as_ref()), desired) {
                (Some(current), Some(desired)) => !Arc::ptr_eq(current, desired),
                (None, None) => false,
                _ => true,
            }
        });
        changed.then(|| current.clone())
    });
    let Some(mut definitions) = definitions else {
        return;
    };
    for (slot, desired) in slots {
        let family = FontFamily::Name(slot.clone());
        if let Some(data) = desired {
            let mut fallback = definitions.families[&FontFamily::Monospace].clone();
            fallback.insert(0, slot.to_string());
            definitions.families.insert(family, fallback);
            definitions.font_data.insert(slot.to_string(), data.clone());
        } else {
            definitions.families.remove(&family);
            definitions.font_data.remove(slot.as_ref());
        }
    }
    ctx.set_fonts(definitions);
    ctx.request_repaint();
}

fn background<T: Send + 'static>(
    work: impl FnOnce() -> FontResult<T> + Send + 'static,
) -> FontResult<Receiver<FontResult<T>>> {
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("sill-editor-font".into())
        .spawn(move || {
            let _ = send.send(work());
        })
        .map_err(|error| format!("Couldn’t start the font worker ({error})."))?;
    Ok(receive)
}

fn poll<T>(receive: &Receiver<FontResult<T>>) -> Option<FontResult<T>> {
    match receive.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Disconnected) => Some(Err(
            "The font worker stopped. Reload the fonts to retry.".into(),
        )),
        Err(TryRecvError::Empty) => None,
    }
}

fn load_from_catalog(catalog: &FontResult<Catalog>, family: &str) -> FontResult<Job> {
    let catalog = catalog.as_ref().map_err(Clone::clone)?;
    let face = catalog.get(family).ok_or_else(|| {
        format!("{family} is unavailable. Install it and reload the fonts, or choose another font.")
    })?;
    let path = face.path.clone();
    let index = face.index;
    let name = family.to_owned();
    let receive = background(move || load_font(&path, index, &name))?;
    Ok(Job::Load(family.to_owned(), receive))
}

fn scan_fonts(mut directories: Vec<PathBuf>) -> Catalog {
    let mut catalog = Catalog::new();
    let mut entries_left = MAX_SCAN_ENTRIES;
    let mut bytes_left = MAX_SCAN_BYTES;
    while let Some(directory) = directories.pop() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries {
            if entries_left == 0 || bytes_left == 0 {
                return catalog;
            }
            entries_left -= 1;
            let Ok(entry) = entry else { continue };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                directories.push(path);
                continue;
            }
            let supported = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["ttf", "otf", "ttc", "otc"]
                        .iter()
                        .any(|format| ext.eq_ignore_ascii_case(format))
                });
            if !supported || !(kind.is_file() || kind.is_symlink()) {
                continue;
            }
            let Ok(bytes) = read_font(&path, MAX_FONT_BYTES.min(bytes_left)) else {
                continue;
            };
            bytes_left -= bytes.len() as u64;
            for index in 0..fonts_in_collection(&bytes).unwrap_or(1).min(64) {
                let Ok(face) = Face::parse(&bytes, index) else {
                    continue;
                };
                let Some(family) = editor_family(&face) else {
                    continue;
                };
                let weight_distance = face.weight().to_number().abs_diff(400);
                let preferred = match catalog.get(&family) {
                    Some(current) => {
                        (weight_distance, &path, index)
                            < (current.weight_distance, &current.path, current.index)
                    }
                    None => catalog.len() < MAX_FAMILIES,
                };
                if preferred {
                    catalog.insert(
                        family,
                        FontFace {
                            path: path.clone(),
                            index,
                            weight_distance,
                        },
                    );
                }
            }
        }
    }
    catalog
}

fn font_directories() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    let mut paths = vec!["/System/Library/Fonts".into(), "/Library/Fonts".into()];
    #[cfg(target_os = "windows")]
    let mut paths = std::env::var_os("WINDIR")
        .map(|path| PathBuf::from(path).join("Fonts"))
        .into_iter()
        .collect::<Vec<_>>();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let mut paths = std::env::var_os("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .map(|dirs| {
            std::env::split_paths(&dirs)
                .map(|path| path.join("fonts"))
                .collect()
        })
        .unwrap_or_else(|| vec!["/usr/share/fonts".into(), "/usr/local/share/fonts".into()]);
    #[cfg(target_os = "macos")]
    paths.extend(dirs::home_dir().map(|path| path.join("Library/Fonts")));
    #[cfg(target_os = "windows")]
    paths.extend(dirs::data_local_dir().map(|path| path.join("Microsoft/Windows/Fonts")));
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        paths.extend(dirs::home_dir().map(|path| path.join(".fonts")));
        paths.extend(dirs::data_dir().map(|path| path.join("fonts")));
    }
    paths
}

fn read_font(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Font file exceeds the supported size or is not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Font file exceeds the supported size",
        ));
    }
    Ok(bytes)
}

fn editor_family(face: &Face<'_>) -> Option<String> {
    if !face.is_monospaced()
        || face.is_italic()
        || face.glyph_index(' ').is_none()
        || face.glyph_index('0').is_none()
        || face.glyph_index('A').is_none()
    {
        return None;
    }
    [name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY]
        .into_iter()
        .find_map(|id| {
            face.names()
                .into_iter()
                .filter(|name| name.name_id == id)
                .filter_map(|name| name.to_string())
                .find(|name| name.len() <= 256 && !name.starts_with('.') && !name.trim().is_empty())
        })
}

fn load_font(path: &Path, index: u32, family: &str) -> FontResult<Arc<FontData>> {
    let bytes = read_font(path, MAX_FONT_BYTES)
        .map_err(|error| format!("Couldn’t read {family} ({error})."))?;
    let actual = Face::parse(&bytes, index)
        .ok()
        .and_then(|face| editor_family(&face));
    if actual.as_deref() != Some(family) {
        return Err(format!(
            "{family} changed on disk. Reload the fonts and try again."
        ));
    }
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    Ok(Arc::new(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_monospace_fonts_and_checks_the_file_again_before_loading() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let mono = directory.path().join("mono.ttf");
        let proportional = directory.path().join("proportional.ttf");
        let fonts = egui::FontDefinitions::default().font_data;
        fs::write(&mono, fonts["Hack"].font.as_ref())?;
        fs::write(&proportional, fonts["Ubuntu-Light"].font.as_ref())?;
        let catalog = scan_fonts(vec![directory.path().to_owned()]);
        let (family, face) = catalog.first_key_value().expect("installed Hack font");
        assert_eq!(catalog.len(), 1);
        assert_eq!(face.path, mono);
        assert!(load_font(&face.path, face.index, family).is_ok());
        fs::write(&mono, b"invalid font")?;
        assert!(load_font(&face.path, face.index, family).is_err());
        Ok(())
    }
}
