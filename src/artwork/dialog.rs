use super::{
    ARTWORK_FILES, ArtworkCache, IMPORTED_ARTWORK, TextIcon, artwork_directory, check_text_icon,
    clear_image, clear_text_icon, decode_text_icon, is_regular_file, paint_text_icon,
    read_text_icon, set_image, set_text_icon,
};
use crate::theme::{self, dialog};
use eframe::egui;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Text,
    Image,
}

struct Settings {
    text: Option<Vec<u8>>,
    imported: bool,
    has_image: bool,
}

impl Settings {
    fn load(root: &Path) -> io::Result<Self> {
        let text = read_text_icon(root)?;
        let mut images = ARTWORK_FILES.map(|_| false);
        if let Ok(directory) = artwork_directory(root) {
            images =
                ARTWORK_FILES.map(|file| is_regular_file(&directory.join(file)).unwrap_or(false));
        }
        Ok(Self {
            text,
            imported: images[0],
            has_image: images.into_iter().any(|exists| exists),
        })
    }
}

enum Action {
    Text(TextIcon),
    Image(PathBuf),
    ResetText,
    ResetImage,
}

pub struct Dialog {
    mode: Mode,
    text: TextIcon,
    path: String,
    source: Option<PathBuf>,
    settings: Option<Settings>,
    loading: Option<Receiver<io::Result<Settings>>>,
    saving: Option<Receiver<io::Result<()>>>,
    error: Option<String>,
    #[cfg(target_os = "macos")]
    picker: Option<Receiver<Option<PathBuf>>>,
}

impl Dialog {
    pub fn saving(&self) -> bool {
        self.saving.is_some()
    }

    pub fn new(ctx: &egui::Context, root: &Path, name: &str) -> Self {
        let text = TextIcon::for_project(root, name);
        let root = root.to_path_buf();
        let (loading, error) = match super::background(ctx, move || Settings::load(&root)) {
            Ok(job) => (Some(job), None),
            Err(error) => (
                None,
                Some(format!("Couldn’t load the project icon. {error}")),
            ),
        };
        Self {
            mode: Mode::Text,
            text,
            path: String::new(),
            source: None,
            settings: None,
            loading,
            saving: None,
            error,
            #[cfg(target_os = "macos")]
            picker: None,
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        name: &str,
        artwork: &mut ArtworkCache,
    ) -> bool {
        if let Some(result) = poll(&mut self.loading) {
            match result {
                Ok(settings) => {
                    if let Some(icon) = settings.text.as_deref().and_then(decode_text_icon) {
                        self.text = icon;
                    } else if settings.text.is_none() && settings.has_image {
                        self.mode = Mode::Image;
                    }
                    self.settings = Some(settings);
                }
                Err(error) => self.error = Some(format!("Couldn’t load the project icon. {error}")),
            }
        }
        if let Some(result) = poll(&mut self.saving) {
            match result {
                Ok(()) => {
                    artwork.invalidate(root);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                    return true;
                }
                Err(error) => {
                    self.error = Some(format!("Couldn’t apply the project icon. {error}"))
                }
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(picker) = &self.picker {
            match picker.try_recv() {
                Ok(path) => {
                    if let Some(path) = path {
                        self.path = path.display().to_string();
                        self.source = Some(path);
                        self.error = None;
                    }
                    self.picker = None;
                }
                Err(TryRecvError::Disconnected) => self.picker = None,
                Err(TryRecvError::Empty) => (),
            }
        }

        let mut action = None;
        let mut cancel = false;
        let response = dialog::show(ctx, egui::Id::new("project-image"), 460.0, |ui| {
            dialog::heading(ui, "Project Image");
            let ready = self.settings.is_some() && self.saving.is_none();
            if self.loading.is_some() {
                ui.label("Loading project icon…");
            }
            if self.settings.is_some() {
                ui.add_enabled_ui(ready, |ui| {
                    let old_mode = self.mode;
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.mode, Mode::Text, "Text Icon");
                        ui.selectable_value(&mut self.mode, Mode::Image, "Image File");
                    });
                    if self.mode != old_mode {
                        self.error = None;
                    }
                    match self.mode {
                        Mode::Text => self.text_fields(ui, root),
                        Mode::Image => self.image_fields(ui, root, name, artwork),
                    }
                });
            }
            if self.saving.is_some() {
                ui.label("Saving project icon…");
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            dialog::footer(ui, |ui| {
                let valid = match self.mode {
                    Mode::Text => self.text.valid(),
                    Mode::Image => !self.path.trim().is_empty(),
                };
                if theme::primary_action(ui, ready && valid, "Apply").clicked() {
                    action = Some(match self.mode {
                        Mode::Text => Action::Text(self.text.clone()),
                        Mode::Image => Action::Image(self.image_source(root)),
                    });
                }
                cancel = ui
                    .add_enabled(self.saving.is_none(), theme::action_button("Cancel"))
                    .clicked();
                if let Some(settings) = &self.settings {
                    let reset = match self.mode {
                        Mode::Text if settings.text.is_some() => {
                            Some(("Reset Text Icon", Action::ResetText))
                        }
                        Mode::Image if settings.imported && settings.text.is_none() => {
                            Some(("Reset Image", Action::ResetImage))
                        }
                        _ => None,
                    };
                    if let Some((label, reset)) = reset
                        && ui.add_enabled(ready, theme::action_button(label)).clicked()
                    {
                        action = Some(reset);
                    }
                }
            });
        });
        if let (Some(action), Some(settings)) = (action, &self.settings) {
            let expected = settings.text.clone();
            let root = root.to_path_buf();
            self.error = None;
            match super::background(ctx, move || apply(&root, action, expected.as_deref())) {
                Ok(job) => self.saving = Some(job),
                Err(error) => {
                    self.error = Some(format!("Couldn’t apply the project icon. {error}"))
                }
            }
        }
        self.saving.is_none() && (cancel || response.should_close())
    }

    fn text_fields(&mut self, ui: &mut egui::Ui, root: &Path) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                let letters = ui.label("Letters");
                if ui
                    .add(
                        theme::text_field(&mut self.text.letters)
                            .char_limit(2)
                            .desired_width(86.0),
                    )
                    .labelled_by(letters.id)
                    .changed()
                {
                    self.error = None;
                }
                if !self.text.valid() {
                    ui.label("Enter one or two letters or digits.");
                }
                ui.horizontal(|ui| {
                    let color = ui.label("Background color");
                    if ui
                        .color_edit_button_srgb(&mut self.text.background)
                        .labelled_by(color.id)
                        .changed()
                    {
                        self.error = None;
                    }
                });
            });
            let (preview, _) =
                ui.allocate_exact_size(egui::Vec2::splat(48.0), egui::Sense::hover());
            paint_text_icon(ui, preview, root, &self.text);
        });
    }

    fn image_fields(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        name: &str,
        artwork: &mut ArtworkCache,
    ) {
        ui.horizontal(|ui| {
            artwork.badge(ui, root, name, 38.0);
            ui.label("Use a PNG or JPEG as this project's icon.");
        });
        let label = ui.label("Image file");
        dialog::trailing_row(ui, |ui| {
            #[cfg(target_os = "macos")]
            if ui
                .add_enabled(self.picker.is_none(), theme::action_button("Browse…"))
                .clicked()
            {
                self.picker = crate::app::pick_path(ui.ctx(), false);
            }
            if ui
                .add(theme::text_field(&mut self.path).desired_width(f32::INFINITY))
                .labelled_by(label.id)
                .changed()
            {
                self.source = None;
                self.error = None;
            }
        });
    }

    fn image_source(&self, root: &Path) -> PathBuf {
        let source = self
            .source
            .clone()
            .unwrap_or_else(|| PathBuf::from(self.path.trim()));
        if let Ok(path) = source.strip_prefix("~")
            && let Some(home) = dirs::home_dir()
        {
            home.join(path)
        } else {
            root.join(source)
        }
    }
}

fn poll<T>(job: &mut Option<Receiver<io::Result<T>>>) -> Option<io::Result<T>> {
    let result = match job.as_ref()?.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Disconnected) => Err(io::Error::other("The project icon task stopped.")),
        Err(TryRecvError::Empty) => return None,
    };
    *job = None;
    Some(result)
}

fn apply(root: &Path, action: Action, expected: Option<&[u8]>) -> io::Result<()> {
    match action {
        Action::Text(icon) => set_text_icon(root, &icon, expected),
        Action::Image(source) => {
            check_text_icon(root, expected)?;
            set_image(root, &source)?;
            clear_text_icon(root, expected).map_err(|error| {
                io::Error::other(format!(
                    "The image was saved to {IMPORTED_ARTWORK}. {error}"
                ))
            })
        }
        Action::ResetText => clear_text_icon(root, expected),
        Action::ResetImage => {
            check_text_icon(root, expected)?;
            clear_image(root)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project::Project, workspace::Workspace};
    use std::time::{Duration, Instant};

    #[test]
    fn project_image_menu_saves_text_icon() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("Sample Project");
        std::fs::create_dir(&root)?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        let mut artwork = ArtworkCache::default();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::apply_style(&ctx);
        let mut render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 750.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.ui(ctx, &mut artwork);
                },
            )
        };
        let find = |output: &egui::FullOutput, matches: &dyn Fn(&egui::accesskit::Node) -> bool| {
            output
                .platform_output
                .accesskit_update
                .as_ref()?
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (!node.is_disabled() && matches(node))
                        .then(|| node.bounds())
                        .flatten()
                })
                .map(|r| egui::pos2(((r.x0 + r.x1) * 0.5) as f32, ((r.y0 + r.y1) * 0.5) as f32))
        };
        let position = |output: &egui::FullOutput, text| {
            find(output, &|node| {
                [node.label(), node.value()].contains(&Some(text))
            })
        };
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let click = |render: &mut dyn FnMut(Vec<egui::Event>) -> egui::FullOutput, pos| {
            for pressed in [true, false] {
                render(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            render(vec![])
        };
        render(vec![]);
        let menu = position(&render(vec![]), "Project menu for Sample Project").unwrap();
        let output = click(&mut render, menu);
        let edit = position(&output, "Project Image…").unwrap();
        click(&mut render, edit);

        let deadline = Instant::now() + Duration::from_secs(5);
        let letters = loop {
            let output = render(vec![]);
            if let Some(letters) = position(&output, "SP") {
                break letters;
            }
            assert!(
                Instant::now() < deadline,
                "project icon fields did not open"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        click(&mut render, letters);
        let output = render(vec![
            key(egui::Key::A, egui::Modifiers::COMMAND),
            egui::Event::Text("XY".into()),
        ]);
        let color = find(&output, &|node| {
            node.role() == egui::accesskit::Role::ColorWell
        })
        .expect("background color button");
        let output = click(&mut render, color);
        let red = find(&output, &|node| {
            node.role() == egui::accesskit::Role::SpinButton
                && node.value().is_some_and(|value| value.starts_with("R "))
        })
        .expect("red channel in color picker");
        click(&mut render, red);
        render(vec![
            key(egui::Key::A, egui::Modifiers::COMMAND),
            egui::Event::Text("230".into()),
        ]);
        render(vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        let output = click(&mut render, color);
        let apply_button = position(&output, "Apply").unwrap();
        click(&mut render, apply_button);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let output = render(vec![]);
            if let Some(icon) = read_text_icon(&root)?.as_deref().and_then(decode_text_icon) {
                assert_eq!(icon.letters, "XY");
                assert_eq!(icon.background[0], 230);
                if position(&output, "Text Icon").is_none() {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "project icon was not saved");
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}
