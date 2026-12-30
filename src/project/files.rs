use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

const COPY_LIMIT: usize = 100_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EntryOperation {
    Rename,
    Move,
    Duplicate,
    Trash,
}

impl EntryOperation {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Rename => "Rename",
            Self::Move => "Move",
            Self::Duplicate => "Duplicate",
            Self::Trash => "Move to Trash",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EntryStamp {
    directory: bool,
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl EntryStamp {
    pub(crate) fn read(root: &Path, path: &Path) -> io::Result<Self> {
        let relative = path.strip_prefix(root).map_err(io::Error::other)?;
        check_project_relative(relative)?;
        if path.canonicalize()? != path {
            return Err(io::Error::other(
                "The path resolves through a symbolic link.",
            ));
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(io::Error::other("Choose a regular file or directory."));
        }
        Ok(Self::from_metadata(&metadata))
    }

    pub(super) fn from_metadata(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            directory: metadata.is_dir(),
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
        }
    }
}

pub(crate) enum EntryChange {
    Moved(PathBuf),
    Created(PathBuf),
    Trashed(Option<PathBuf>),
}

pub(crate) fn change_entry(
    root: &Path,
    path: &Path,
    operation: EntryOperation,
    expected: &EntryStamp,
    destination: &Path,
) -> io::Result<EntryChange> {
    if EntryStamp::read(root, path)? != *expected {
        return Err(io::Error::other(
            "The source changed. Reopen this action and review it again.",
        ));
    }
    if operation == EntryOperation::Trash {
        return trash(path).map(EntryChange::Trashed);
    }
    let target = entry_destination(root, path, operation, destination)?;
    if operation != EntryOperation::Duplicate {
        return rename_exclusive(path, &target).map(|()| EntryChange::Moved(target));
    }

    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("Missing destination"))?;
    let pending = tempfile::Builder::new()
        .prefix(".sill-copy-")
        .tempdir_in(parent)?;
    let staged = pending.path().join("entry");
    let mut remaining = COPY_LIMIT;
    copy_entry(path, &staged, &mut remaining)?;
    if EntryStamp::read(root, path)? != *expected {
        return Err(io::Error::other(
            "The source changed during the copy. Try again.",
        ));
    }
    rename_exclusive(&staged, &target)?;
    Ok(EntryChange::Created(target))
}

pub(crate) fn entry_destination(
    root: &Path,
    path: &Path,
    operation: EntryOperation,
    destination: &Path,
) -> io::Result<PathBuf> {
    let destination = if operation == EntryOperation::Rename {
        if destination.components().count() != 1 {
            return Err(io::Error::other("Enter a file or folder name."));
        }
        path.parent()
            .and_then(|parent| parent.strip_prefix(root).ok())
            .unwrap_or_else(|| Path::new(""))
            .join(destination)
    } else {
        destination.to_owned()
    };
    let target = checked_target(root, &destination)?;
    if target.starts_with(path) {
        return Err(io::Error::other("Choose a destination outside the source."));
    }
    Ok(target)
}

pub(crate) fn create_text_file(root: &Path, relative: &Path, text: &str) -> io::Result<PathBuf> {
    crate::editor::check_source(text.as_bytes())?;
    let path = checked_target(root, relative)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing parent folder"))?;
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    pending.write_all(text.as_bytes())?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(&path)?;
    Ok(path)
}

pub(crate) fn create_package(root: &Path, relative: &Path, text: &str) -> io::Result<PathBuf> {
    let target = checked_target(root, relative)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if name.is_empty()
        || name.starts_with(|c: char| c.is_ascii_digit())
        || !name.chars().all(|c| c == '_' || c.is_alphanumeric())
    {
        return Err(io::Error::other(
            "Choose a Python package name using letters, digits and underscores.",
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let temporary = tempfile::tempdir_in(target.parent().unwrap())?;
        let staging = temporary.path().canonicalize()?;
        create_text_file(&staging, Path::new("__init__.py"), text)?;
        rename_exclusive(&staging, &target)?;
        Ok(target.join("__init__.py"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        fs::create_dir(&target)?;
        create_text_file(&target, Path::new("__init__.py"), text).map_err(|error| {
            match fs::remove_dir(&target) {
                Ok(()) => error,
                Err(cleanup) => io::Error::other(format!(
                    "{error}. The folder {} remains. {cleanup}",
                    target.display()
                )),
            }
        })
    }
}

fn checked_target(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    check_project_relative(relative)?;
    let target = root.join(relative);
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("Missing parent folder"))?;
    if parent.canonicalize()? != parent {
        return Err(io::Error::other(
            "Choose a folder inside the project without symbolic links.",
        ));
    }
    Ok(target)
}

fn check_project_relative(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || !path.components().all(|component| {
            matches!(component, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")
                && !name.eq_ignore_ascii_case(".sill"))
        })
    {
        return Err(io::Error::other(
            "Choose a path inside the project outside its metadata folders.",
        ));
    }
    Ok(())
}

fn copy_entry(source: &Path, target: &Path, remaining: &mut usize) -> io::Result<()> {
    *remaining = remaining.checked_sub(1).ok_or_else(|| {
        io::Error::other("This directory contains too many entries to duplicate.")
    })?;
    let metadata = fs::symlink_metadata(source)?;
    let before = EntryStamp::from_metadata(&metadata);
    if metadata.is_file() {
        let mut input = File::open(source)?;
        if EntryStamp::from_metadata(&input.metadata()?) != before {
            return Err(io::Error::other("The source changed during the copy."));
        }
        let mut output = File::create_new(target)?;
        io::copy(&mut input, &mut output)?;
        output.set_permissions(metadata.permissions())?;
    } else if metadata.is_dir() {
        fs::create_dir(target)?;
        for item in fs::read_dir(source)? {
            let item = item?;
            check_project_relative(Path::new(&item.file_name()))?;
            copy_entry(&item.path(), &target.join(item.file_name()), remaining)?;
        }
        fs::set_permissions(target, metadata.permissions())?;
    } else {
        return Err(io::Error::other(
            "The source contains a symbolic link or special file.",
        ));
    }
    if EntryStamp::from_metadata(&fs::symlink_metadata(source)?) != before {
        return Err(io::Error::other("The source changed during the copy."));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Both paths are NUL-terminated and remain alive for the call.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"));
        }
        units.push(0);
        Ok(units)
    }

    let (from, to) = (wide(from)?, wide(to)?);
    // Both strings are live and NUL-terminated. Zero flags disallow replacement
    // and copy/delete fallbacks, including when Trash is on another volume.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Exclusive directory moves are unavailable on this platform.",
        ));
    }
    fs::hard_link(from, to)?;
    if let Err(error) = fs::remove_file(from) {
        return match fs::remove_file(to) {
            Ok(()) => Err(error),
            Err(cleanup) => Err(io::Error::other(format!(
                "{error}. A copy remains at {}. {cleanup}",
                to.display()
            ))),
        };
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn trash(path: &Path) -> io::Result<Option<PathBuf>> {
    use objc2::runtime::{AnyObject, Bool};
    let url = objc2_foundation::NSURL::from_file_path(path)
        .ok_or_else(|| io::Error::other("Couldn’t open this path in the system Trash."))?;
    // NSFileManager owns the returned manager; both optional out parameters are unused.
    let success: Bool = unsafe {
        let manager: *mut AnyObject =
            objc2::msg_send![objc2::class!(NSFileManager), defaultManager];
        objc2::msg_send![manager, trashItemAtURL: &*url,
            resultingItemURL: std::ptr::null_mut::<*mut AnyObject>(),
            error: std::ptr::null_mut::<*mut AnyObject>()]
    };
    if success.as_bool() {
        Ok(None)
    } else {
        Err(io::Error::other(
            "Couldn’t move this entry to the system Trash.",
        ))
    }
}

#[cfg(not(target_os = "macos"))]
fn trash(path: &Path) -> io::Result<Option<PathBuf>> {
    let home = std::env::var_os("SILL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|directory| directory.join("Sill")))
        .ok_or_else(|| io::Error::other("Sill’s local data directory is unavailable."))?;
    move_to_recovery(path, &home.join("trash"))
}

#[cfg(any(test, not(target_os = "macos")))]
fn move_to_recovery(path: &Path, trash: &Path) -> io::Result<Option<PathBuf>> {
    fs::create_dir_all(trash)?;
    let recovery = tempfile::Builder::new()
        .prefix("recovery-")
        .tempdir_in(trash)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Missing file name"))?;
    rename_exclusive(path, &recovery.path().join(name))?;
    Ok(Some(recovery.keep().join(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_directory_failure_keeps_the_original_and_retries_are_recoverable() -> io::Result<()>
    {
        let project = tempfile::tempdir()?;
        let source = project.path().join("folder");
        fs::create_dir(&source)?;
        fs::write(source.join("notes"), "keep")?;
        let blocked = project.path().join("blocked");
        fs::write(&blocked, "occupied")?;
        assert!(move_to_recovery(&source, &blocked).is_err());
        assert_eq!(fs::read_to_string(source.join("notes"))?, "keep");
        assert_eq!(fs::read_to_string(blocked)?, "occupied");
        let trash = project.path().join("trash");
        let saved = move_to_recovery(&source, &trash)?.unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read_to_string(saved.join("notes"))?, "keep");
        fs::write(&source, "a file with the same name")?;
        let copy = move_to_recovery(&source, &trash)?.unwrap();
        assert_ne!(saved, copy);
        assert_eq!(fs::read_to_string(copy)?, "a file with the same name");
        assert_eq!(fs::read_to_string(saved.join("notes"))?, "keep");
        Ok(())
    }

    #[test]
    fn directory_operations_preserve_nested_contents_and_refuse_collisions() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let source = root.join("original");
        fs::create_dir_all(source.join("nested"))?;
        fs::write(source.join("nested/file"), "original")?;
        let stamp = EntryStamp::read(&root, &source)?;
        change_entry(
            &root,
            &source,
            EntryOperation::Duplicate,
            &stamp,
            Path::new("copy"),
        )?;
        let copy = root.join("copy");
        assert_eq!(fs::read_to_string(copy.join("nested/file"))?, "original");
        fs::write(copy.join("nested/file"), "keep")?;
        assert!(rename_exclusive(&source, &copy).is_err());
        assert_eq!(fs::read_to_string(copy.join("nested/file"))?, "keep");
        change_entry(
            &root,
            &source,
            EntryOperation::Rename,
            &stamp,
            Path::new("renamed"),
        )?;
        assert!(!source.exists());
        let renamed = root.join("renamed");
        let stamp = EntryStamp::read(&root, &renamed)?;
        change_entry(
            &root,
            &renamed,
            EntryOperation::Move,
            &stamp,
            Path::new("copy/moved"),
        )?;
        assert_eq!(
            fs::read_to_string(copy.join("moved/nested/file"))?,
            "original"
        );
        Ok(())
    }

    #[test]
    fn project_file_moves_and_copies_do_not_overwrite_or_follow_links() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let source = create_text_file(&root, Path::new("source.txt"), "hello")?;
        let stamp = EntryStamp::read(&root, &source)?;
        assert!(
            change_entry(
                &root,
                &source,
                EntryOperation::Move,
                &stamp,
                Path::new("../escape")
            )
            .is_err()
        );
        let target = create_text_file(&root, Path::new("target.txt"), "keep")?;
        assert!(
            change_entry(
                &root,
                &source,
                EntryOperation::Move,
                &stamp,
                Path::new("target.txt")
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&target)?, "keep");
        let duplicated = change_entry(
            &root,
            &source,
            EntryOperation::Duplicate,
            &stamp,
            Path::new("copy.txt"),
        )?;
        assert!(
            matches!(duplicated, EntryChange::Created(path) if fs::read_to_string(&path).ok().as_deref() == Some("hello"))
        );
        let moved = change_entry(
            &root,
            &source,
            EntryOperation::Rename,
            &stamp,
            Path::new("new.txt"),
        )?;
        assert!(matches!(moved, EntryChange::Moved(path) if path.is_file()));
        assert!(!source.exists());
        Ok(())
    }
}
