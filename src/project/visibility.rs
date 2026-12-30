use super::{
    MAX_CONFIG_BYTES, SETTINGS_DIR, config_file_exists, config_too_large,
    ensure_settings_directory, generated_directory, read_small_file,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    ops::Bound::{Included, Unbounded},
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

const VISIBILITY_FILE: &str = "file-visibility.json";
static SAVE: Mutex<()> = Mutex::new(());

#[derive(Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct FileVisibility {
    always_show: BTreeSet<PathBuf>,
}

impl FileVisibility {
    pub(crate) fn load(root: &Path) -> io::Result<Self> {
        parse(read(root)?.as_deref())
    }

    pub(crate) fn save(root: &Path, path: &Path, show: bool) -> io::Result<Self> {
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        if !valid_relative(relative) || path.canonicalize()? != path || !path.is_dir() {
            return Err(io::Error::other("Choose a folder inside the project."));
        }

        let _save = SAVE
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        let previous = read(root)?;
        let mut visibility = parse(previous.as_deref())?;
        let changed = if show {
            visibility.always_show.insert(relative.to_path_buf())
        } else {
            visibility.always_show.remove(relative)
        };
        if !changed {
            return Ok(visibility);
        }

        let directory = root.join(SETTINGS_DIR);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                ensure_settings_directory(&directory)?;
            }
            Err(error) => return Err(error),
        }
        let mut bytes = serde_json::to_vec_pretty(&visibility)?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(config_too_large());
        }
        let mut pending = tempfile::NamedTempFile::new_in(&directory)?;
        pending.write_all(&bytes)?;
        pending.as_file().sync_all()?;
        if read(root)? != previous {
            return Err(io::Error::other("Folder visibility changed on disk."));
        }
        let settings_path = directory.join(VISIBILITY_FILE);
        if previous.is_some() {
            pending.persist(settings_path)?;
        } else {
            pending.persist_noclobber(settings_path)?;
        }
        Ok(visibility)
    }

    pub(crate) fn shows(&self, root: &Path, path: &Path, name: &str, directory: bool) -> bool {
        if !directory {
            return name.starts_with(".env") || matches!(name, ".gitignore" | ".dockerignore");
        }
        name == ".circleci"
            || path.strip_prefix(root).is_ok_and(|relative| {
                self.always_show
                    .range::<Path, _>((Included(relative), Unbounded))
                    .next()
                    .is_some_and(|marked| marked.starts_with(relative))
            })
    }

    pub(crate) fn toggle_for(&self, root: &Path, path: &Path, name: &str) -> Option<bool> {
        let relative = path.strip_prefix(root).ok()?;
        if relative.as_os_str().is_empty() {
            return None;
        }
        if self.always_show.contains(relative) {
            Some(false)
        } else {
            ((name.starts_with('.') && name != ".circleci") || generated_directory(name))
                .then_some(true)
        }
    }
}

fn read(root: &Path) -> io::Result<Option<Vec<u8>>> {
    let directory = root.join(SETTINGS_DIR);
    if !ensure_settings_directory(&directory)? {
        return Ok(None);
    }
    let path = directory.join(VISIBILITY_FILE);
    config_file_exists(&path)?
        .then(|| read_small_file(&path))
        .transpose()
}

fn parse(bytes: Option<&[u8]>) -> io::Result<FileVisibility> {
    let Some(bytes) = bytes else {
        return Ok(FileVisibility::default());
    };
    let settings: FileVisibility = serde_json::from_slice(bytes)?;
    if settings
        .always_show
        .iter()
        .any(|path| !valid_relative(path))
    {
        return Err(io::Error::other(
            "Folder visibility uses project-relative paths.",
        ));
    }
    Ok(settings)
}

fn valid_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
