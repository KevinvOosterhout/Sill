use super::valid_relative;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const REVISIONS_PER_FILE: usize = 32;
const MAX_PROJECT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PROJECT_REVISIONS: usize = 2048;
const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;
const MAX_LABEL_BYTES: usize = 4096;
const MAX_PATH_BYTES: usize = 64 * 1024;
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub(super) struct Storage {
    directory: PathBuf,
    project: Vec<u8>,
}

#[derive(Clone, Copy)]
pub(super) enum SnapshotKind {
    Opened,
    Saved,
    Draft,
    Checkpoint,
}

impl SnapshotKind {
    fn key(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Saved => "saved",
            Self::Draft => "draft",
            Self::Checkpoint => "checkpoint",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        match key {
            "opened" => Some(Self::Opened),
            "saved" => Some(Self::Saved),
            "draft" => Some(Self::Draft),
            "checkpoint" => Some(Self::Checkpoint),
            _ => None,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Opened => "Opened",
            Self::Saved => "Saved",
            Self::Draft => "Draft",
            Self::Checkpoint => "Checkpoint",
        }
    }
}

pub(super) struct Revision {
    path: PathBuf,
    pub(super) timestamp: u128,
    pub(super) kind: SnapshotKind,
}

impl Revision {
    pub(super) fn read(&self) -> io::Result<String> {
        let checkpoint = matches!(self.kind, SnapshotKind::Checkpoint);
        let bytes = read_limited(
            &self.path,
            MAX_SNAPSHOT_BYTES + if checkpoint { MAX_LABEL_BYTES } else { 0 },
        )?;
        let text = if checkpoint {
            let newline = bytes
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or_else(|| io::Error::other("Checkpoint label is missing."))?;
            bytes[newline + 1..].to_vec()
        } else {
            bytes
        };
        String::from_utf8(text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub(super) fn label(&self) -> String {
        if matches!(self.kind, SnapshotKind::Checkpoint)
            && let Ok(file) = File::open(&self.path)
        {
            let mut reader = BufReader::new(file.take(MAX_LABEL_BYTES as u64));
            let mut line = Vec::new();
            if reader.read_until(b'\n', &mut line).is_ok()
                && let Ok(label) = serde_json::from_slice::<String>(&line)
            {
                return label;
            }
        }
        self.kind.label().into()
    }

    fn from_path(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_str()?.strip_suffix(".txt")?;
        let (timestamp, _) = name.split_once('-')?;
        let (_, kind) = name.rsplit_once('-')?;
        Some(Self {
            timestamp: timestamp.parse().ok()?,
            kind: SnapshotKind::from_key(kind)?,
            path,
        })
    }
}

impl Storage {
    pub(super) fn new(base: PathBuf, root: &Path) -> Self {
        let project = encode_path(root);
        Self {
            directory: base.join(path_key(&project)),
            project,
        }
    }

    pub(super) fn record(&self, relative: &Path, text: &str, kind: SnapshotKind) -> io::Result<()> {
        self.record_with_label(relative, text, kind, None)
    }

    pub(super) fn checkpoint(&self, relative: &Path, text: &str, label: &str) -> io::Result<()> {
        self.record_with_label(relative, text, SnapshotKind::Checkpoint, Some(label))
    }

    fn record_with_label(
        &self,
        relative: &Path,
        text: &str,
        kind: SnapshotKind,
        label: Option<&str>,
    ) -> io::Result<()> {
        if text.len() > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::other(
                "The file is larger than the Local History limit.",
            ));
        }
        let project_path = self.directory.join("project-path");
        ensure_identity(&project_path, &self.project)?;
        let relative = encode_path(relative);
        let directory = self.directory.join(path_key(&relative));
        ensure_identity(&directory.join("file-path"), &relative)?;
        let revisions = read_revisions(&directory)?;
        if label.is_none()
            && let Some(last) = revisions.first()
            && last.read().is_ok_and(|previous| previous == text)
        {
            return Ok(());
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let pid = std::process::id();
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let filename = format!(
            "{timestamp:039}-{pid:010}-{sequence:020}-{}.txt",
            kind.key()
        );
        let revision = directory.join(filename);
        if let Some(label) = label {
            let mut content = serde_json::to_vec(label)?;
            if content.len() >= MAX_LABEL_BYTES {
                return Err(io::Error::other("The checkpoint label is too long."));
            }
            content.push(b'\n');
            content.extend(text.as_bytes());
            persist(&revision, &content)?;
        } else {
            persist(&revision, text.as_bytes())?;
        }
        for revision in revisions.into_iter().skip(REVISIONS_PER_FILE - 1) {
            remove_snapshot(&revision.path)?;
        }
        Ok(())
    }

    pub(super) fn files(&self) -> io::Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for directory in self.file_directories()? {
            let raw = read_limited(&directory.join("file-path"), MAX_PATH_BYTES)?;
            let Some(relative) = decode_path(raw) else {
                continue;
            };
            if valid_relative(&relative) && !read_revisions(&directory)?.is_empty() {
                files.push(relative);
            }
        }
        files.sort();
        Ok(files)
    }

    pub(super) fn recent_files(&self) -> io::Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for directory in self.file_directories()? {
            let raw = read_limited(&directory.join("file-path"), MAX_PATH_BYTES)?;
            let Some(relative) = decode_path(raw).filter(|path| valid_relative(path)) else {
                continue;
            };
            if let Some(revision) = read_revisions(&directory)?
                .into_iter()
                .find(|revision| !matches!(revision.kind, SnapshotKind::Opened))
            {
                files.push((std::cmp::Reverse(revision.timestamp), relative));
            }
        }
        files.sort_unstable();
        Ok(files.into_iter().map(|(_, path)| path).collect())
    }

    pub(super) fn revisions(&self, relative: &Path) -> io::Result<Vec<Revision>> {
        if !self.exists()? {
            return Ok(Vec::new());
        }
        let relative = encode_path(relative);
        let directory = self.directory.join(path_key(&relative));
        match read_limited(&directory.join("file-path"), MAX_PATH_BYTES) {
            Ok(content) if content == relative => read_revisions(&directory),
            Ok(_) => Err(io::Error::other(
                "The Local History file identifier is already in use.",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn prune(&self) -> io::Result<()> {
        let mut all = Vec::new();
        for directory in self.file_directories()? {
            all.extend(read_revisions(&directory)?);
        }
        all.sort_unstable_by_key(|revision| std::cmp::Reverse(revision.timestamp));
        let mut retained_bytes = 0u64;
        for (index, revision) in all.into_iter().enumerate() {
            let size = match revision.path.metadata() {
                Ok(metadata) => metadata.len(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if index >= MAX_PROJECT_REVISIONS
                || retained_bytes.saturating_add(size) > MAX_PROJECT_BYTES
            {
                remove_snapshot(&revision.path)?;
            } else {
                retained_bytes += size;
            }
        }
        Ok(())
    }

    fn file_directories(&self) -> io::Result<Vec<PathBuf>> {
        let mut directories = Vec::new();
        if !self.exists()? {
            return Ok(directories);
        }
        for item in fs::read_dir(&self.directory)? {
            let item = item?;
            if item.file_type()?.is_dir() && item.path().join("file-path").is_file() {
                directories.push(item.path());
            }
        }
        Ok(directories)
    }

    fn exists(&self) -> io::Result<bool> {
        match read_limited(&self.directory.join("project-path"), MAX_PATH_BYTES) {
            Ok(content) if content == self.project => Ok(true),
            Ok(_) => Err(io::Error::other(
                "The Local History project identifier is already in use.",
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

fn read_revisions(directory: &Path) -> io::Result<Vec<Revision>> {
    let mut revisions = Vec::new();
    for item in fs::read_dir(directory)? {
        let item = item?;
        if item.file_type()?.is_file()
            && let Some(revision) = Revision::from_path(item.path())
        {
            revisions.push(revision);
        }
    }
    revisions.sort_unstable_by(|a, b| b.path.cmp(&a.path));
    Ok(revisions)
}

fn ensure_identity(path: &Path, expected: &[u8]) -> io::Result<()> {
    match read_limited(path, MAX_PATH_BYTES) {
        Ok(actual) if expected == actual => return Ok(()),
        Ok(_) => {
            return Err(io::Error::other(
                "The Local History identifier is already in use.",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let directory = path
        .parent()
        .expect("history files are stored in a directory");
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    match persist(path, expected) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if read_limited(path, MAX_PATH_BYTES)? == expected {
                Ok(())
            } else {
                Err(io::Error::other(
                    "The Local History identifier is already in use.",
                ))
            }
        }
        result => result,
    }
}

fn persist(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .expect("history files are stored in a directory");
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

fn read_limited(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The Local History entry is too large.",
        ));
    }
    Ok(bytes)
}

fn remove_snapshot(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn path_key(bytes: &[u8]) -> String {
    let mut key = 0xcbf29ce484222325u64;
    for &byte in bytes {
        key = (key ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    format!("{key:016x}")
}

#[cfg(unix)]
fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
fn decode_path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(OsString::from_vec(bytes).into())
}

#[cfg(windows)]
fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(windows)]
fn decode_path(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    Some(OsString::from_wide(&units).into())
}

#[cfg(not(any(unix, windows)))]
fn encode_path(path: &Path) -> Vec<u8> {
    path.as_os_str().to_string_lossy().as_bytes().to_vec()
}

#[cfg(not(any(unix, windows)))]
fn decode_path(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes)
        .ok()
        .map(OsString::from)
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_retains_the_latest_revisions() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let storage = Storage::new(temporary.path().join("archive"), temporary.path());
        let relative = Path::new("source.rs");
        for revision in 0..REVISIONS_PER_FILE + 3 {
            storage.record(
                relative,
                &format!("revision {revision}"),
                SnapshotKind::Draft,
            )?;
        }
        let revisions = storage.revisions(relative)?;
        assert_eq!(revisions.len(), REVISIONS_PER_FILE);
        assert_eq!(
            revisions.first().unwrap().read()?,
            format!("revision {}", REVISIONS_PER_FILE + 2)
        );
        assert_eq!(revisions.last().unwrap().read()?, "revision 3");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn archives_round_trip_non_utf8_file_names() -> io::Result<()> {
        use std::os::unix::ffi::OsStringExt;

        let temporary = tempfile::tempdir()?;
        let storage = Storage::new(temporary.path().join("archive"), temporary.path());
        let path = PathBuf::from(OsString::from_vec(b"test-\xff.txt".into()));
        storage.record(&path, "text", SnapshotKind::Saved)?;
        assert_eq!(storage.files()?, vec![path.clone()]);
        assert_eq!(storage.revisions(&path)?[0].read()?, "text");
        Ok(())
    }
}
