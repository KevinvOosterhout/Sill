use super::{
    appearance_settings::{self, background, receive, storage_directory},
    search_tools::{Keymap, Settings},
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

const MAX: usize = 384 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: u8,
    appearance: appearance_settings::Preferences,
    keymap: Settings,
}

fn parse(text: &str) -> io::Result<Profile> {
    if text.len() > MAX {
        return Err(io::Error::other("Settings file exceeds 384 KiB."));
    }
    let value: serde_json::Value = serde_json::from_str(text)?;
    let appearance = appearance_settings::parse_export(&value["appearance"].to_string())
        .map_err(io::Error::other)?;
    if value["version"] != 1 || !value["keymap"]["overrides"].is_object() {
        return Err(io::Error::other(
            "Choose a Sill settings profile (version 1).",
        ));
    }
    let mut profile: Profile = serde_json::from_value(value)?;
    profile.appearance = appearance;
    if serde_json::to_vec_pretty(&profile.keymap)?.len() > 256 * 1024 {
        return Err(io::Error::other("The keymap exceeds 256 KiB."));
    }
    Ok(profile)
}

fn directory() -> io::Result<PathBuf> {
    Ok(storage_directory()
        .ok_or_else(|| io::Error::other("No application settings folder."))?
        .join("profiles"))
}

fn list() -> io::Result<Vec<String>> {
    let dir = directory()?;
    fs::create_dir_all(&dir)?;
    let mut names = Vec::new();
    for file in fs::read_dir(dir)?.take(256) {
        let file = file?;
        if file.file_type()?.is_file()
            && let Some(name) = file
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn save(path: &Path, text: &str) -> io::Result<()> {
    parse(text)?;
    let mut tmp = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| io::Error::other("Choose a file path."))?,
    )?;
    tmp.write_all(text.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

enum Output {
    List(Vec<String>),
    Preview(String),
    Saved,
}
#[derive(Default)]
pub(super) struct Profiles {
    names: Option<Vec<String>>,
    name: String,
    transfer: String,
    path: String,
    pending: Option<Receiver<io::Result<Output>>>,
    message: String,
    preview: Option<Profile>,
}
impl Profiles {
    fn request(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce() -> io::Result<Output> + Send + 'static,
    ) {
        self.message.clear();
        self.preview = None;
        match background(ctx, job) {
            Ok(rx) => self.pending = Some(rx),
            Err(error) => self.message = error.to_string(),
        }
    }

    pub(super) fn poll(&mut self) {
        if let Some(result) = self.pending.as_ref().and_then(receive) {
            self.pending = None;
            match result {
                Ok(Output::List(names)) => self.names = Some(names),
                Ok(Output::Preview(text)) => {
                    self.transfer = text;
                    self.review();
                }
                Ok(Output::Saved) => self.message = "Settings exported.".into(),
                Err(error) => {
                    self.message = format!(
                        "Couldn’t complete profile operation. {error} Check the path and retry."
                    )
                }
            }
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        keymap: &mut Keymap,
    ) -> Option<appearance_settings::Preferences> {
        let ctx = ui.ctx().clone();
        if self.names.is_none() && !self.busy() {
            self.names = Some(vec![]);
            self.request(&ctx, || list().map(Output::List));
        }
        self.poll();
        ui.label("Profiles include appearance for all windows and this project’s shortcuts, quick lists and macros. Trust, tools, credentials and run configurations stay separate.");
        appearance_settings::status_ui(ui);
        let ready = keymap.profile_ready(ui) && !appearance_settings::persisting(&ctx);
        if self.busy() {
            ui.spinner();
            return None;
        }
        let current = || {
            serde_json::to_string_pretty(&Profile {
                version: 1,
                appearance: (*appearance_settings::preferences(&ctx)).clone(),
                keymap: keymap.profile(),
            })
            .map_err(io::Error::from)
        };
        let mut load = None;
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .hint_text("New profile name")
                    .char_limit(64)
                    .desired_width(170.),
            );
            if ui
                .add_enabled(
                    ready && !self.name.trim().is_empty(),
                    egui::Button::new("Save profile"),
                )
                .clicked()
            {
                let name = self.name.trim().to_owned();
                let text = current();
                self.request(&ctx, move || {
                    if !name
                        .chars()
                        .all(|c| c.is_alphanumeric() || " -_".contains(c))
                    {
                        return Err(io::Error::other("Use letters, numbers, spaces, - or _."));
                    }
                    save(&directory()?.join(format!("{name}.json")), &text?)?;
                    list().map(Output::List)
                });
            }
            if ui.button("Refresh").clicked() {
                self.request(&ctx, || list().map(Output::List));
            }
        });
        ui.horizontal_wrapped(|ui| {
            for name in self.names.iter().flatten() {
                if ui.button(name).clicked() {
                    load = Some(directory().map(|dir| dir.join(format!("{name}.json"))));
                }
            }
        });
        ui.separator();
        ui.add(
            egui::TextEdit::singleline(&mut self.path)
                .desired_width(f32::INFINITY)
                .hint_text("Absolute JSON path or ~/…"),
        );
        ui.horizontal_wrapped(|ui| {
            let path = crate::app::expand_path(self.path.trim());
            if ui
                .add_enabled(path.is_absolute(), egui::Button::new("Import Settings…"))
                .clicked()
            {
                load = Some(Ok(path.clone()));
            }
            if ui
                .add_enabled(
                    ready && path.is_absolute(),
                    egui::Button::new("Export Settings…"),
                )
                .clicked()
            {
                let text = current();
                self.request(&ctx, move || {
                    save(&path, &text?)?;
                    Ok(Output::Saved)
                });
            }
            if ui
                .add_enabled(ready, egui::Button::new("Copy JSON"))
                .clicked()
            {
                match current() {
                    Ok(text) => ctx.copy_text(text),
                    Err(error) => self.message = error.to_string(),
                }
            }
        });
        if let Some(path) = load {
            self.request(&ctx, move || {
                let path = path?;
                if !fs::symlink_metadata(&path)?.is_file() {
                    return Err(io::Error::other("Choose a regular file."));
                }
                let mut text = String::new();
                fs::File::open(path)?
                    .take(MAX as u64 + 1)
                    .read_to_string(&mut text)?;
                if text.len() > MAX {
                    return Err(io::Error::other("Profile exceeds 384 KiB."));
                }
                Ok(Output::Preview(text))
            });
        }
        egui::ScrollArea::vertical()
            .id_salt("transfer")
            .max_height(90.)
            .show(ui, |ui| {
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut self.transfer)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .char_limit(MAX)
                            .hint_text("Paste a Sill settings profile"),
                    )
                    .changed()
                {
                    self.preview = None;
                }
            });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Review JSON").clicked() {
                self.review();
            }
            if ui.button("Review defaults").clicked() {
                self.preview = Some(Profile {
                    version: 1,
                    appearance: Default::default(),
                    keymap: Default::default(),
                });
                self.transfer.clear();
                self.message.clear();
            }
        });
        ui.label(&self.message);
        if let Some(profile) = &self.preview {
            ui.label(format!("Replace global appearance (zoom {:.0}%) and current project keymap. {} Save a profile first to keep your current choices.",profile.appearance.zoom*100.,profile.keymap.summary()));
            if ui
                .add_enabled(
                    ready && !self.busy(),
                    egui::Button::new("Apply reviewed settings"),
                )
                .clicked()
            {
                let profile = self.preview.take().unwrap();
                keymap.apply_profile(profile.keymap, &ctx);
                self.message = "Applied. Check appearance and keymap save messages here.".into();
                return Some(profile.appearance);
            }
        }
        None
    }

    fn review(&mut self) {
        self.message.clear();
        self.preview = match parse(&self.transfer) {
            Ok(profile) => Some(profile),
            Err(error) => {
                self.message = format!("Invalid profile. {error}");
                None
            }
        };
    }
}

#[test]
fn profiles_validate_before_applying_and_never_overwrite() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("profile.json");
    let text = serde_json::to_string(&Profile {
        version: 1,
        appearance: Default::default(),
        keymap: Default::default(),
    })?;
    save(&path, &text)?;
    assert!(save(&path, &text).is_err());
    assert_eq!(parse(&text)?.version, 1);
    assert!(parse("{}").is_err());
    assert!(parse(&text.replace("\"version\":1", "\"version\":2")).is_err());
    Ok(())
}
