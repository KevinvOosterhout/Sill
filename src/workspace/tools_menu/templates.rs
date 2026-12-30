use crate::{
    app::{self, ProjectRequest},
    project::rename_exclusive,
    theme::{self, dialog},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

const ENTRY_LIMIT: usize = 6_000;
const BYTE_LIMIT: u64 = 32 * 1024 * 1024;
const ARCHIVE_LIMIT: u64 = 48 * 1024 * 1024;
const HEADER_LIMIT: u64 = 4096;
const FILE_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Header {
    format: u32,
    name: String,
    description: String,
    entries: usize,
}

#[derive(Clone)]
struct Summary {
    path: PathBuf,
    header: Header,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    path: String,
    data: Option<String>,
    executable: bool,
}

enum Page {
    Save {
        name: String,
        description: String,
    },
    Manage {
        templates: Vec<Summary>,
        selected: Option<usize>,
        destination: String,
        deleting: bool,
    },
}

enum Outcome {
    List(Vec<Summary>),
    Saved(String),
    Created(PathBuf),
    Deleted(Vec<Summary>, String),
}

#[derive(Default)]
pub(super) struct State {
    page: Option<Page>,
    pending: Option<Receiver<io::Result<Outcome>>>,
    error: Option<String>,
    message: Option<String>,
}

impl State {
    pub(super) fn is_open(&self) -> bool {
        self.page.is_some()
    }

    pub(super) fn working(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn open_save(&mut self, root: &Path) {
        *self = Self {
            page: Some(Page::Save {
                name: root
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into(),
                description: String::new(),
            }),
            ..Self::default()
        };
    }

    pub(super) fn open_manage(&mut self, ctx: &egui::Context) {
        *self = Self {
            page: Some(Page::Manage {
                templates: Vec::new(),
                selected: None,
                destination: String::new(),
                deleting: false,
            }),
            ..Self::default()
        };
        self.start(ctx, || list(&store()?).map(Outcome::List));
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        task: impl FnOnce() -> io::Result<Outcome> + Send + 'static,
    ) {
        self.error = None;
        self.message = None;
        let (sender, receiver) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        match std::thread::Builder::new()
            .name("sill-project-template".into())
            .spawn(move || {
                let _ = sender.send(task());
                repaint.request_repaint_of(viewport);
            }) {
            Ok(_) => self.pending = Some(receiver),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context, root: &Path, dirty: bool) {
        if let Some(result) = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(io::Error::other("The template task stopped.")))
                }
                Err(TryRecvError::Empty) => None,
            })
        {
            self.pending = None;
            match result {
                Ok(Outcome::Created(path)) => {
                    self.page = None;
                    app::request_project(ctx, ProjectRequest::Open(path));
                }
                Ok(Outcome::Saved(name)) => self.message = Some(format!("Saved template {name}.")),
                Ok(Outcome::Deleted(items, name)) => {
                    self.reset_list(items);
                    self.message = Some(format!("Removed template {name}."));
                }
                Ok(Outcome::List(items)) => self.reset_list(items),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let busy = self.working();
        let Some(page) = &mut self.page else { return };
        let mut job = None;
        let response = dialog::show(
            ctx,
            egui::Id::new("workspace-project-templates"),
            620.0,
            |ui| {
                let title = match page {
                    Page::Save { .. } => "Save Project as Template",
                    Page::Manage { .. } => "Manage Project Templates",
                };
                let close = ui
                    .add_enabled_ui(!busy, |ui| dialog::header(ui, title))
                    .inner;
                if busy {
                    ui.spinner();
                }
                if let Some(message) = &self.message {
                    ui.colored_label(crate::theme::colors(ui.ctx()).success, message);
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add_enabled_ui(!busy, |ui| match page {
                Page::Save { name, description } => {
                    ui.add(theme::text_field(name).hint_text("Template name").char_limit(90).desired_width(f32::INFINITY));
                    ui.add(theme::text_field(description).hint_text("Description (optional)").char_limit(400).desired_width(f32::INFINITY));
                    ui.label("The template captures saved files and reusable project settings. Version-control metadata, generated output, and common credential files are skipped.");
                    if dirty {
                        ui.label("Save all open files before capturing the project.");
                    }
                    if dialog::footer(ui, |ui| theme::primary_action(ui, !dirty && !name.trim().is_empty(), "Save Template").clicked()) {
                        job = Some(Job::Save(name.trim().to_owned(), description.trim().to_owned()));
                    }
                }
                Page::Manage { templates, selected, destination, deleting } => {
                    if templates.is_empty() && !busy {
                        ui.label("There are no saved project templates.");
                    }
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        for (index, item) in templates.iter().enumerate() {
                            if ui.selectable_label(*selected == Some(index), &item.header.name).clicked() {
                                *selected = Some(index);
                                *deleting = false;
                            }
                        }
                    });
                    if let Some(item) = selected.and_then(|index| templates.get(index)) {
                        if !item.header.description.is_empty() {
                            ui.label(&item.header.description);
                        }
                        ui.label(format!("{} files and folders", item.header.entries));
                        if *deleting {
                            ui.label(format!("Remove the saved template {}?", item.header.name));
                            ui.horizontal(|ui| {
                                if ui.button("Keep Template").clicked() { *deleting = false; }
                                if ui.button("Remove Template").clicked() { job = Some(Job::Delete(item.clone())); }
                            });
                        } else {
                            ui.add(theme::text_field(destination).hint_text("New project folder").char_limit(4096).desired_width(f32::INFINITY));
                            dialog::footer(ui, |ui| {
                                if theme::primary_action(ui, !destination.trim().is_empty(), "Create Project").clicked() {
                                    job = Some(Job::Create(item.clone(), super::user_path(root, destination)));
                                }
                                if ui.button("Remove…").clicked() { *deleting = true; }
                            });
                        }
                    }
                    if ui.button("Refresh Templates").clicked() { job = Some(Job::List); }
                }
            });
                close
            },
        );
        if !busy && (response.inner || response.should_close()) {
            self.page = None;
        } else if let Some(job) = job {
            let root = root.to_owned();
            self.start(ctx, move || job.run(&root));
        }
    }

    fn reset_list(&mut self, templates: Vec<Summary>) {
        if let Some(Page::Manage {
            templates: saved,
            selected,
            deleting,
            ..
        }) = &mut self.page
        {
            *saved = templates;
            *selected = None;
            *deleting = false;
        }
    }
}

enum Job {
    Save(String, String),
    Create(Summary, PathBuf),
    Delete(Summary),
    List,
}

impl Job {
    fn run(self, root: &Path) -> io::Result<Outcome> {
        let store = store()?;
        match self {
            Self::Save(name, description) => {
                capture(root, &store, &name, &description)?;
                Ok(Outcome::Saved(name))
            }
            Self::Create(template, path) => {
                instantiate(&template.path, &path).map(Outcome::Created)
            }
            Self::Delete(template) => {
                fs::remove_file(template.path)?;
                Ok(Outcome::Deleted(list(&store)?, template.header.name))
            }
            Self::List => list(&store).map(Outcome::List),
        }
    }
}

fn store() -> io::Result<PathBuf> {
    std::env::var_os("SILL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|directory| directory.join("Sill")))
        .map(|directory| directory.join("project-templates"))
        .ok_or_else(|| io::Error::other("No application data folder is available."))
}

fn list(store: &Path) -> io::Result<Vec<Summary>> {
    let children = match fs::read_dir(store) {
        Ok(children) => children,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut items = Vec::new();
    for child in children.take(512) {
        let child = child?;
        let path = child.path();
        if path.extension().is_none_or(|ext| ext != "silltemplate") || !child.file_type()?.is_file()
        {
            continue;
        }
        if let Ok(header) = header(&mut BufReader::new(File::open(&path)?)) {
            items.push(Summary { path, header });
        }
    }
    items.sort_by_cached_key(|summary| summary.header.name.to_lowercase());
    Ok(items)
}

fn header(reader: &mut impl BufRead) -> io::Result<Header> {
    let mut line = String::new();
    reader.take(HEADER_LIMIT).read_line(&mut line)?;
    let parsed: Header = serde_json::from_str(&line).map_err(io::Error::other)?;
    if parsed.format != 1 || parsed.entries > ENTRY_LIMIT || parsed.name.trim().is_empty() {
        return Err(io::Error::other(
            "The project template metadata is invalid or unsupported.",
        ));
    }
    Ok(parsed)
}

fn capture(root: &Path, store: &Path, name: &str, description: &str) -> io::Result<PathBuf> {
    if name.trim().is_empty() || name.len() > 360 || description.len() > 1600 {
        return Err(io::Error::other(
            "Enter a template name and a short description.",
        ));
    }
    fs::create_dir_all(store)?;
    let store = store.canonicalize()?;
    let entries = inventory(root, &store)?;
    let mut file = tempfile::NamedTempFile::new_in(&store)?;
    let stamp = file
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("Couldn’t name the template."))?;
    let target = store.join(format!("project-{stamp}.silltemplate"));
    let header = Header {
        format: 1,
        name: name.into(),
        description: description.into(),
        entries: entries.len(),
    };
    json_line(&mut file, &header)?;
    let mut remaining = BYTE_LIMIT;
    for (path, directory) in entries {
        let portable = relative_name(root, &path)?;
        let metadata = fs::symlink_metadata(&path)?;
        if path.canonicalize()? != path
            || (directory && !metadata.is_dir())
            || (!directory && !metadata.is_file())
        {
            return Err(io::Error::other(format!(
                "{} changed during template capture.",
                path.display()
            )));
        }
        let executable = !directory && is_executable(&metadata);
        let data = if directory {
            None
        } else {
            let mut bytes = Vec::new();
            let limit = FILE_LIMIT.min(remaining);
            File::open(&path)?.take(limit + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Err(io::Error::other(format!(
                    "{} exceeds the template size limit.",
                    path.display()
                )));
            }
            remaining -= bytes.len() as u64;
            Some(STANDARD.encode(bytes))
        };
        json_line(
            &mut file,
            &Entry {
                path: portable,
                data,
                executable,
            },
        )?;
    }
    if file.as_file().metadata()?.len() > ARCHIVE_LIMIT {
        return Err(io::Error::other(
            "The saved project template exceeds the archive size limit.",
        ));
    }
    file.as_file().sync_all()?;
    file.persist_noclobber(&target)
        .map_err(|error| error.error)?;
    Ok(target)
}

fn json_line(writer: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(io::Error::other)?;
    writer.write_all(b"\n")
}

fn inventory(root: &Path, store: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
    let mut paths = Vec::new();
    let mut pending = vec![root.to_owned()];
    let mut examined = 0;
    while let Some(directory) = pending.pop() {
        for child in fs::read_dir(&directory)? {
            let child = child?;
            examined += 1;
            if examined > ENTRY_LIMIT * 4 || paths.len() >= ENTRY_LIMIT {
                return Err(io::Error::other(
                    "The project has too many template entries.",
                ));
            }
            let name = child.file_name();
            let path = child.path();
            let kind = child.file_type()?;
            if path == store || omitted(&name.to_string_lossy(), kind.is_dir()) {
                continue;
            }
            if kind.is_dir() {
                paths.push((path.clone(), true));
                pending.push(path);
            } else if kind.is_file() {
                paths.push((path, false));
            }
        }
    }
    paths.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(paths)
}

fn omitted(name: &str, directory: bool) -> bool {
    let name = name.to_ascii_lowercase();
    if directory {
        return matches!(
            name.as_str(),
            ".git"
                | ".hg"
                | ".svn"
                | ".ssh"
                | ".aws"
                | ".cache"
                | ".venv"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | "coverage"
                | "__pycache__"
        );
    }
    let sample = [".example", ".sample", ".template"]
        .iter()
        .any(|suffix| name.ends_with(suffix));
    (!sample && (name == ".env" || name.starts_with(".env.")))
        || matches!(
            name.as_str(),
            ".git"
                | ".git-credentials"
                | ".netrc"
                | ".npmrc"
                | "http-client.private.env.json"
                | "id_rsa"
                | "id_ed25519"
                | ".ds_store"
        )
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn relative_name(root: &Path, path: &Path) -> io::Result<String> {
    path.strip_prefix(root)
        .map_err(io::Error::other)?
        .components()
        .map(|part| {
            let Component::Normal(part) = part else {
                return Err(io::Error::other("Invalid template path."));
            };
            let name = part
                .to_str()
                .filter(|name| portable_component(name))
                .ok_or_else(|| {
                    io::Error::other("Template paths must use portable UTF-8 filenames.")
                })?;
            Ok(name)
        })
        .collect::<io::Result<Vec<_>>>()
        .map(|parts| parts.join("/"))
}

fn portable_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}

fn instantiate(template: &Path, destination: &Path) -> io::Result<PathBuf> {
    let name = destination
        .file_name()
        .ok_or_else(|| io::Error::other("Enter a new project folder."))?;
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("Choose an existing parent folder."))?
        .canonicalize()?;
    let destination = parent.join(name);
    if fs::symlink_metadata(&destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "The project folder already exists.",
        ));
    }
    let source = fs::symlink_metadata(template)?;
    if !source.is_file() || source.len() > ARCHIVE_LIMIT {
        return Err(io::Error::other(
            "The project template is invalid or exceeds its size limit.",
        ));
    }
    let mut reader = BufReader::new(File::open(template)?.take(ARCHIVE_LIMIT + 1));
    let header = header(&mut reader)?;
    let staging = tempfile::tempdir_in(&parent)?;
    let mut paths = BTreeSet::new();
    let mut remaining = BYTE_LIMIT;
    for _ in 0..header.entries {
        let mut line = String::new();
        (&mut reader)
            .take(FILE_LIMIT * 2 + 4096)
            .read_line(&mut line)?;
        let entry: Entry = serde_json::from_str(&line).map_err(io::Error::other)?;
        if !entry.path.split('/').all(portable_component) || !paths.insert(entry.path.clone()) {
            return Err(io::Error::other(
                "The project template contains an invalid or duplicate path.",
            ));
        }
        let path = staging.path().join(entry.path);
        if let Some(data) = entry.data {
            let bytes = STANDARD.decode(data).map_err(io::Error::other)?;
            if bytes.len() as u64 > FILE_LIMIT.min(remaining) {
                return Err(io::Error::other(
                    "The project template exceeds its extracted size limit.",
                ));
            }
            remaining -= bytes.len() as u64;
            let directory = path
                .parent()
                .ok_or_else(|| io::Error::other("The template file has no parent."))?;
            fs::create_dir_all(directory)?;
            super::write_new_with_permissions(&path, &bytes, entry.executable)?;
        } else {
            fs::create_dir_all(path)?;
        }
    }
    if !reader.fill_buf()?.is_empty() {
        return Err(io::Error::other("The project template has extra data."));
    }
    rename_exclusive(staging.path(), &destination)?;
    let _ = staging.keep();
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn captures_project_structure_and_binary_files_without_credentials_or_overwrite()
    -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let top = temporary.path().canonicalize()?;
        let root = top.join("source");
        fs::create_dir_all(root.join("src/empty"))?;
        fs::create_dir_all(root.join("target"))?;
        fs::write(root.join(".env"), b"secret")?;
        fs::write(root.join(".env.example"), b"template")?;
        fs::write(root.join("target/generated"), b"cache")?;
        fs::write(root.join("src/logo.bin"), [0u8, 255, 44])?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&top, root.join("link"))?;
        let store = top.join("templates");
        let archive = capture(&root, &store, "Example", "Description")?;
        assert_eq!(list(&store)?[0].header.name, "Example");
        let target = instantiate(&archive, &top.join("new-project"))?;
        assert_eq!(fs::read(target.join("src/logo.bin"))?, [0, 255, 44]);
        assert!(target.join("src/empty").is_dir());
        assert!(target.join(".env.example").is_file());
        assert!(
            !target.join(".env").exists()
                && !target.join("target").exists()
                && !target.join("link").exists()
        );
        assert_eq!(
            instantiate(&archive, &target).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        Ok(())
    }

    #[test]
    fn rejects_parent_paths_before_publishing_the_project() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let folder = temporary.path().canonicalize()?;
        let archive = folder.join("bad.silltemplate");
        fs::write(
            &archive,
            concat!(
                "{\"format\":1,\"name\":\"Unsafe\",\"description\":\"\",\"entries\":1}\n",
                "{\"path\":\"../outside\",\"data\":\"T0s=\",\"executable\":false}\n"
            ),
        )?;
        let destination = folder.join("new");
        assert!(instantiate(&archive, &destination).is_err());
        assert!(!destination.exists() && !folder.join("outside").exists());
        Ok(())
    }
}
