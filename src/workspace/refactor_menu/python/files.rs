use std::{
    collections::BTreeSet,
    fs, io,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use super::{MAX_OUTPUT, Source};

pub(in crate::workspace::refactor_menu) enum Files {
    Export(NotebookExport),
    Move(Move),
}

impl Files {
    pub(in crate::workspace::refactor_menu) fn artifacts(&self) -> &[(PathBuf, Vec<u8>)] {
        match self {
            Self::Export(export) => &export.files,
            Self::Move(_) => &[],
        }
    }

    pub(in crate::workspace::refactor_menu) fn move_paths(&self) -> Option<(&Path, &Path)> {
        match self {
            Self::Move(movement) => Some((&movement.source, &movement.destination)),
            Self::Export(_) => None,
        }
    }

    pub(in crate::workspace::refactor_menu) fn move_text(&self) -> Option<&str> {
        match self {
            Self::Move(movement) => Some(&movement.new_text),
            Self::Export(_) => None,
        }
    }

    pub(in crate::workspace::refactor_menu) fn apply(&self, root: &Path) -> Result<(), String> {
        match self {
            Self::Export(export) => export
                .apply(root)
                .map_err(|error| format!("Couldn’t write the notebook export. {error}")),
            Self::Move(movement) => movement
                .apply(root)
                .map_err(|error| format!("Couldn’t convert the Python module or package. {error}")),
        }
    }
}

pub(in crate::workspace::refactor_menu) struct NotebookExport {
    base: PathBuf,
    files: Vec<(PathBuf, Vec<u8>)>,
    #[cfg(unix)]
    executable: bool,
}

impl NotebookExport {
    pub(super) fn prepare(
        source: &Source,
        staged: &Path,
        manifest: &[String],
        _executable: bool,
    ) -> Result<Self, String> {
        if manifest.is_empty() || manifest.len() > 96 {
            return Err("The notebook export must contain between 1 and 96 output files.".into());
        }
        let base = source
            .path
            .parent()
            .ok_or("The notebook needs a parent folder.")?;
        directory(&source.root, base).map_err(|error| error.to_string())?;
        let mut bytes_remaining = MAX_OUTPUT;
        let mut files = Vec::new();
        let mut seen = BTreeSet::new();
        for entry in manifest {
            let path = Path::new(entry);
            if path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
                || path.as_os_str().is_empty()
            {
                return Err("The export contains a filename outside its output folder.".into());
            }
            let staged_path = staged.join(path);
            regular_file(staged, &staged_path).map_err(|error| error.to_string())?;
            let bytes =
                read_bounded(&staged_path, bytes_remaining).map_err(|error| error.to_string())?;
            bytes_remaining -= bytes.len() as u64;
            let destination = base.join(path);
            if !seen.insert(destination.clone()) {
                return Err("The export contains duplicate output filenames.".into());
            }
            files.push((destination, bytes));
        }
        let export = Self {
            base: base.to_owned(),
            files,
            #[cfg(unix)]
            executable: _executable,
        };
        export
            .validate(&source.root)
            .map_err(|error| error.to_string())?;
        Ok(export)
    }

    fn validate(&self, root: &Path) -> io::Result<BTreeSet<PathBuf>> {
        directory(root, &self.base)?;
        let mut directories = BTreeSet::new();
        for (path, _) in &self.files {
            if !path.starts_with(&self.base) {
                return Err(io::Error::other(
                    "The export target is outside the notebook folder.",
                ));
            }
            for parent in path
                .ancestors()
                .skip(1)
                .take_while(|ancestor| *ancestor != self.base)
            {
                absent(parent)?;
                directories.insert(parent.to_owned());
            }
            absent(path)?;
        }
        Ok(directories)
    }

    fn apply(&self, root: &Path) -> io::Result<()> {
        let directories = self.validate(root)?;
        let mut staged = Vec::new();
        for (path, bytes) in &self.files {
            #[cfg(unix)]
            let permissions = {
                use std::os::unix::fs::PermissionsExt;
                (self.executable
                    && self.files.first().is_some_and(|(main, _)| main == path)
                    && bytes.starts_with(b"#!"))
                .then(|| fs::Permissions::from_mode(0o700))
            };
            #[cfg(not(unix))]
            let permissions = None;
            staged.push((path, bytes, stage(&self.base, bytes, permissions)?));
        }
        let mut made_dirs = Vec::new();
        let mut installed = Vec::new();
        let result = (|| {
            for new in directories {
                directory(root, parent(&new)?)?;
                fs::create_dir(&new)?;
                made_dirs.push(new);
            }
            for (path, bytes, output) in staged {
                directory(root, parent(path)?)?;
                install(output, path)?;
                installed.push((path, bytes));
            }
            Ok(())
        })();
        if result.is_err() {
            for (path, bytes) in installed.into_iter().rev() {
                if regular_file(root, path).is_ok()
                    && read_bounded(path, bytes.len() as u64).is_ok_and(|current| &current == bytes)
                {
                    let _ = fs::remove_file(path);
                }
            }
            for new in made_dirs.into_iter().rev() {
                let _ = fs::remove_dir(new);
            }
        }
        result
    }
}

pub(in crate::workspace::refactor_menu) struct Move {
    source: PathBuf,
    destination: PathBuf,
    old_bytes: Vec<u8>,
    new_bytes: Vec<u8>,
    new_text: String,
    package: PathBuf,
    to_package: bool,
}

impl Move {
    pub(super) fn prepare(source: &Source, to_package: bool, result: &str) -> Result<Self, String> {
        let package = if to_package {
            source.path.with_extension("")
        } else {
            parent(&source.path)
                .map_err(|error| error.to_string())?
                .to_owned()
        };
        let destination = if to_package {
            package.join("__init__.py")
        } else {
            package.with_file_name(format!(
                "{}.py",
                package
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("A Python package needs a UTF-8 folder name.")?,
            ))
        };
        let old_bytes =
            read_existing(&source.root, &source.path).map_err(|error| error.to_string())?;
        let new_bytes = encode_snapshot(&old_bytes, &source.text, result)?;
        let movement = Self {
            source: source.path.clone(),
            destination,
            old_bytes,
            new_bytes,
            new_text: result.to_owned(),
            package,
            to_package,
        };
        movement
            .validate(&source.root)
            .map_err(|error| error.to_string())?;
        Ok(movement)
    }

    fn validate(&self, root: &Path) -> io::Result<()> {
        let anchor = parent(&self.package)?;
        directory(root, anchor)?;
        if read_existing(root, &self.source)? != self.old_bytes {
            return Err(io::Error::other(
                "The source changed on disk. Reload it and request the conversion again.",
            ));
        }
        if self.to_package {
            absent(&self.package)?;
        } else {
            directory(root, &self.package)?;
            for entry in fs::read_dir(&self.package)? {
                if entry?.path() != self.source {
                    return Err(io::Error::other(
                        "Move other package contents before converting it to a single module.",
                    ));
                }
            }
        }
        absent(&self.destination)
    }

    fn apply(&self, root: &Path) -> io::Result<()> {
        self.validate(root)?;
        let anchor = parent(&self.package)?;
        let permissions = fs::metadata(&self.source)?.permissions();
        let package_permissions = (!self.to_package)
            .then(|| fs::metadata(&self.package).map(|metadata| metadata.permissions()))
            .transpose()?;
        let output = stage(anchor, &self.new_bytes, Some(permissions))?;
        let backup = tempfile::Builder::new()
            .prefix(".sill-python-move-")
            .tempdir_in(anchor)?;
        let saved = backup.path().join("original");
        fs::rename(&self.source, &saved)?;

        let mut changed_dir = false;
        let result = (|| {
            if read_existing(root, &saved)? != self.old_bytes {
                return Err(io::Error::other("The source changed during conversion."));
            }
            if self.to_package {
                fs::create_dir(&self.package)?;
            } else {
                fs::remove_dir(&self.package)?;
            }
            changed_dir = true;
            directory(root, parent(&self.destination)?)?;
            install(output, &self.destination)?;
            Ok(())
        })();
        if let Err(error) = result {
            if changed_dir {
                if self.to_package {
                    let _ = fs::remove_dir(&self.package);
                } else if fs::create_dir(&self.package).is_ok()
                    && let Some(permissions) = package_permissions
                {
                    let _ = fs::set_permissions(&self.package, permissions);
                }
            }
            let restore = parent(&self.source)
                .and_then(|folder| directory(root, folder))
                .and_then(|()| fs::hard_link(&saved, &self.source));
            if let Err(restore) = restore {
                return Err(io::Error::other(format!(
                    "{error} Couldn’t put the original file back ({restore}). Recover it at {}.",
                    backup.keep().join("original").display()
                )));
            }
            return Err(error);
        }
        Ok(())
    }
}

fn encode_snapshot(bytes: &[u8], before: &str, after: &str) -> Result<Vec<u8>, String> {
    let utf8_bom = b"\xef\xbb\xbf";
    let (bom, text) = if let Some(data) = bytes.strip_prefix(utf8_bom) {
        (utf8_bom.as_slice(), std::str::from_utf8(data))
    } else {
        (&[][..], std::str::from_utf8(bytes))
    };
    let text = text.map_err(|_| "Save the Python source as UTF-8 before converting it.")?;
    let lf = text.matches('\n').count();
    let cr = text.matches('\r').count();
    let crlf = text.matches("\r\n").count();
    let separator = if crlf > 0 && lf == crlf && cr == crlf {
        "\r\n"
    } else if cr > 0 && lf == 0 {
        "\r"
    } else {
        "\n"
    };
    let text = if separator == "\n" {
        std::borrow::Cow::Borrowed(text)
    } else {
        std::borrow::Cow::Owned(text.replace(separator, "\n"))
    };
    if text != before {
        return Err("Save the current source, or reload the file if it changed on disk, before converting it.".into());
    }
    if before == after {
        return Ok(bytes.to_vec());
    }
    let mut result = bom.to_vec();
    if separator == "\n" {
        result.extend_from_slice(after.as_bytes());
    } else {
        result.extend_from_slice(after.replace('\n', separator).as_bytes());
    }
    Ok(result)
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("The file needs a parent folder."))
}

fn directory(root: &Path, path: &Path) -> io::Result<()> {
    if path.starts_with(root)
        && path.canonicalize().as_deref().ok() == Some(path)
        && fs::symlink_metadata(path)?.is_dir()
    {
        Ok(())
    } else {
        Err(io::Error::other(
            "Choose a regular folder inside the current project.",
        ))
    }
}

fn regular_file(root: &Path, path: &Path) -> io::Result<()> {
    directory(root, parent(path)?)?;
    if fs::symlink_metadata(path)?.is_file() {
        Ok(())
    } else {
        Err(io::Error::other(
            "Choose a regular file inside the current project.",
        ))
    }
}

fn absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists.", path.display()),
        )),
    }
}

fn read_existing(root: &Path, path: &Path) -> io::Result<Vec<u8>> {
    regular_file(root, path)?;
    read_bounded(path, 2 * 1024 * 1024)
}

fn read_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::other(
            "Files exceeded the refactoring size limit.",
        ));
    }
    Ok(data)
}

fn stage(
    parent: &Path,
    bytes: &[u8],
    permissions: Option<fs::Permissions>,
) -> io::Result<tempfile::NamedTempFile> {
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    output.write_all(bytes)?;
    if let Some(permissions) = permissions {
        output.as_file().set_permissions(permissions)?;
    }
    output.as_file().sync_all()?;
    Ok(output)
}

fn install(staged: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    staged
        .persist_noclobber(path)
        .map(|_| ())
        .map_err(|error| error.error)
}
