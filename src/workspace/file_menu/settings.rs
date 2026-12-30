use crate::{editor::Syntax, lsp::languages::Language, runner::RunConfig};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const MAX_SETTINGS_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct ProjectSettings {
    pub power_save: bool,
    pub essential_highlighting: bool,
    pub file_types: BTreeMap<PathBuf, Kind>,
    pub template_data: BTreeMap<PathBuf, Kind>,
    pub attached_folders: Vec<PathBuf>,
}

impl ProjectSettings {
    pub fn clean_paths(&mut self, root: &Path) {
        self.file_types.retain(|path, _| relative(path));
        self.template_data.retain(|path, _| relative(path));
        self.attached_folders
            .retain(|path| path.is_absolute() && path != root);
        self.attached_folders.sort();
        self.attached_folders.dedup();
        self.attached_folders.truncate(16);
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct NewProjectSettings {
    pub power_save: bool,
    pub essential_highlighting: bool,
    pub run_templates: Vec<RunConfig>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Kind {
    Plain,
    Python,
    JavaScript,
    TypeScript,
    Vue,
    Rust,
    Json,
    Toml,
    Yaml,
    Dotenv,
    Html,
    Css,
    Xml,
    Markdown,
    Dockerfile,
}

impl Kind {
    pub const ALL: [Self; 15] = [
        Self::Plain,
        Self::Python,
        Self::JavaScript,
        Self::TypeScript,
        Self::Vue,
        Self::Rust,
        Self::Json,
        Self::Toml,
        Self::Yaml,
        Self::Dotenv,
        Self::Html,
        Self::Css,
        Self::Xml,
        Self::Markdown,
        Self::Dockerfile,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => "Plain text",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Vue => "Vue",
            Self::Rust => "Rust",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Dotenv => Syntax::Dotenv.name(),
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Xml => "XML",
            Self::Markdown => "Markdown",
            Self::Dockerfile => "Dockerfile",
        }
    }

    pub fn syntax(self) -> Syntax {
        match self {
            Self::Python => Syntax::Python,
            Self::JavaScript => Syntax::JavaScript,
            Self::TypeScript => Syntax::TypeScript,
            Self::Vue | Self::Html => Syntax::Vue,
            Self::Xml => Syntax::Xml,
            Self::Css => Syntax::Css,
            Self::Rust => Syntax::Rust,
            Self::Json => Syntax::Json,
            Self::Toml => Syntax::Toml,
            Self::Yaml => Syntax::Yaml,
            Self::Dotenv => Syntax::Dotenv,
            Self::Dockerfile => Syntax::Dockerfile,
            Self::Markdown => Syntax::Markdown,
            Self::Plain => Syntax::Plain,
        }
    }

    pub fn language(self) -> Option<Language> {
        let (key, id) = match self {
            Self::Plain | Self::Dotenv => return None,
            Self::Python => ("python", "python"),
            Self::JavaScript => ("typescript", "javascript"),
            Self::TypeScript => ("typescript", "typescript"),
            Self::Vue => ("vue", "vue"),
            Self::Rust => ("rust", "rust"),
            Self::Json => ("json", "json"),
            Self::Toml => ("toml", "toml"),
            Self::Yaml => ("yaml", "yaml"),
            Self::Html => ("html", "html"),
            Self::Css => ("css", "css"),
            Self::Xml => ("xml", "xml"),
            Self::Markdown => ("markdown", "markdown"),
            Self::Dockerfile => ("dockerfile", "dockerfile"),
        };
        Some(Language {
            key: key.into(),
            id: id.into(),
        })
    }
}

pub(super) fn project_path(root: &Path) -> PathBuf {
    root.join(".sill/file-settings.json")
}

pub(super) fn user_path() -> io::Result<PathBuf> {
    std::env::var_os("SILL_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::config_dir().map(|directory| directory.join("Sill")))
        .map(|path| path.join("new-project-settings.json"))
        .ok_or_else(|| io::Error::other("Sill’s configuration directory is unavailable."))
}

pub(in crate::workspace) fn read<T: DeserializeOwned + Default>(
    path: &Path,
) -> io::Result<Stored<T>> {
    let previous = read_bytes(path)?;
    let value = previous
        .as_ref()
        .map(|bytes| serde_json::from_slice(bytes))
        .transpose()?
        .unwrap_or_default();
    Ok(Stored { previous, value })
}

pub(in crate::workspace) struct Stored<T> {
    pub previous: Option<Vec<u8>>,
    pub value: T,
}

impl<T: Serialize> Stored<T> {
    pub fn save(self, path: &Path) -> io::Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing settings directory"))?;
        fs::create_dir_all(parent)?;
        let mut bytes = serde_json::to_vec_pretty(&self.value)?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_SETTINGS_BYTES {
            return Err(io::Error::other("The settings exceed 512 KiB."));
        }
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        pending.write_all(&bytes)?;
        pending.as_file().sync_all()?;
        if self.previous != read_bytes(path)? {
            return Err(io::Error::other(
                "Settings changed on disk. Reload and retry.",
            ));
        }
        if self.previous.is_some() {
            pending.persist(path)?;
        } else {
            pending.persist_noclobber(path)?;
        }
        Ok(Self {
            previous: Some(bytes),
            value: self.value,
        })
    }
}

fn read_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if let Some(parent) = path.parent() {
        match fs::symlink_metadata(parent) {
            Ok(metadata) if metadata.is_dir() => (),
            Ok(_) => {
                return Err(io::Error::other(
                    "The settings directory must be a regular directory.",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Err(io::Error::other("The settings must be a regular file.")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.len() > MAX_SETTINGS_BYTES {
        return Err(io::Error::other("The settings exceed 512 KiB."));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::Error::other("The settings exceed 512 KiB."));
    }
    Ok(Some(bytes))
}

pub(super) fn relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|part| {
            matches!(
                part,
                Component::Normal(name) if !name.eq_ignore_ascii_case(".git")
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_do_not_overwrite_an_external_edit() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let path = project_path(project.path());
        let stored = Stored {
            previous: None,
            value: ProjectSettings::default(),
        }
        .save(&path)?;
        fs::write(&path, br#"{"powerSave": true}"#)?;
        assert!(stored.save(&path).is_err());
        assert!(read::<ProjectSettings>(&path)?.value.power_save);
        Ok(())
    }
}
