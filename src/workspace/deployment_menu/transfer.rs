use super::{Operation, Plan, Settings, Target};
use crate::runner::{RunConfig, RunKind};
use std::{
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

pub(super) const MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024;
const MAX_UPLOAD_FILES: usize = 96;

pub(super) struct Prepared {
    pub config: RunConfig,
    pub result: ProcessResult,
    pub _assets: Vec<tempfile::TempPath>,
}

pub(super) enum ProcessResult {
    Transfer,
    Browse,
    SyncPreview(Plan),
    Download {
        local: PathBuf,
        staged: tempfile::TempPath,
        expected: Option<String>,
        compare: bool,
    },
}

impl Prepared {
    pub fn exceeded_download_size(&self) -> bool {
        matches!(&self.result, ProcessResult::Download { staged, .. }
            if fs::metadata(staged).is_ok_and(|metadata| metadata.len() > MAX_DOWNLOAD_BYTES))
    }
}

pub(super) fn prepare(project: &Path, plan: Plan, settings: &Settings) -> io::Result<Prepared> {
    plan.target.validate()?;
    let title = plan.operation.title().to_owned();
    if let Operation::Sync { upload, preview } = plan.operation {
        validate_sync_path(project, &plan.path)?;
        let local = project.join(&plan.path);
        let remote = plan.target.remote(&plan.path)?;
        if !remote
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'-' | b'_'))
        {
            return Err(io::Error::other(
                "rsync paths use letters, digits, slashes, dots, dashes, and underscores. Use SFTP for other names.",
            ));
        }
        let source = if upload {
            format!("{}/", path_text(&local)?)
        } else {
            format!("{}:{remote}/", plan.target.destination())
        };
        let destination = if upload {
            format!("{}:{remote}/", plan.target.destination())
        } else {
            format!("{}/", path_text(&local)?)
        };
        let ssh = format!(
            "ssh -p {} -oBatchMode=yes -oStrictHostKeyChecking=yes -oConnectTimeout=10",
            plan.target.port,
        );
        let mut args = vec![
            String::from("--recursive"),
            "--times".into(),
            "--no-implied-dirs".into(),
            "--itemize-changes".into(),
            "--exclude=.git".into(),
            "--exclude=.sill".into(),
            "-e".into(),
            ssh,
        ];
        if preview {
            args.push("--dry-run".into());
        }
        if !upload {
            args.push("--ignore-existing".into());
        }
        args.extend(["--".into(), source, destination]);
        return Ok(Prepared {
            config: command(title, "rsync", args),
            result: if preview {
                ProcessResult::SyncPreview(plan)
            } else {
                ProcessResult::Transfer
            },
            _assets: Vec::new(),
        });
    }

    let mut batch = tempfile::Builder::new().prefix("Sill-sftp-").tempfile()?;
    let timestamp = if settings.preserve_times { "-p " } else { "" };
    let result = match plan.operation {
        Operation::Upload => {
            if plan.files.is_empty() || plan.files.len() > MAX_UPLOAD_FILES {
                return Err(io::Error::other("Select 1–96 saved files in the project."));
            }
            let mut folders = std::collections::BTreeSet::new();
            for relative in &plan.files {
                let local = checked_file(project, relative)?;
                let parents: Vec<_> = relative
                    .ancestors()
                    .skip(1)
                    .filter(|path| !path.as_os_str().is_empty())
                    .collect();
                for parent in parents.into_iter().rev() {
                    if folders.insert(parent) {
                        writeln!(batch, "-mkdir {}", quote(&plan.target.remote(parent)?)?)?;
                    }
                }
                let dest = plan.target.remote(relative)?;
                let folder = dest
                    .rsplit_once('/')
                    .ok_or_else(|| io::Error::other("Missing remote directory."))?
                    .0;
                let unique = tempfile::Builder::new()
                    .prefix(".sill-upload-")
                    .tempfile()?;
                let name = unique
                    .path()
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| {
                        io::Error::other("Couldn’t allocate a temporary upload name.")
                    })?;
                let temporary = format!("{folder}/{name}");
                writeln!(
                    batch,
                    "put {timestamp}{} {}",
                    quote(&path_text(&local)?)?,
                    quote(&temporary)?
                )?;
                writeln!(batch, "rename {} {}", quote(&temporary)?, quote(&dest)?)?;
            }
            ProcessResult::Transfer
        }
        Operation::Download | Operation::Compare => {
            let path = checked_relative(&plan.path, false)?;
            let local = project.join(path);
            let parent = local
                .parent()
                .ok_or_else(|| io::Error::other("Missing destination folder."))?;
            if !parent.canonicalize()?.starts_with(project) || parent.canonicalize()? != parent {
                return Err(io::Error::other(
                    "Use an existing folder inside the project.",
                ));
            }
            let expected = match fs::symlink_metadata(&local) {
                Ok(metadata) if metadata.is_file() => {
                    let path = checked_file(project, path)?;
                    Some(crate::editor::read_source_text(&path)?)
                }
                Ok(_) => {
                    return Err(io::Error::other(
                        "The destination is already used by a directory or link.",
                    ));
                }
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && plan.operation == Operation::Download =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            let staged = tempfile::Builder::new()
                .prefix("Sill-download-")
                .tempfile()?
                .into_temp_path();
            let remote = plan.target.remote(path)?;
            writeln!(
                batch,
                "get {timestamp}{} {}",
                quote(&remote)?,
                quote(&path_text(staged.as_ref())?)?
            )?;
            ProcessResult::Download {
                local,
                staged,
                expected,
                compare: plan.operation == Operation::Compare,
            }
        }
        Operation::Browse => {
            let remote = plan.target.remote(&plan.path)?;
            writeln!(batch, "cd {}", quote(&remote)?)?;
            writeln!(batch, "pwd")?;
            writeln!(batch, "ls -la")?;
            ProcessResult::Browse
        }
        Operation::Sync { .. } => unreachable!(),
    };
    batch.flush()?;
    let batch = batch.into_temp_path();
    let args = [
        "-oBatchMode=yes".into(),
        "-oStrictHostKeyChecking=yes".into(),
        "-oConnectTimeout=10".into(),
        "-P".into(),
        plan.target.port.to_string(),
        "-b".into(),
        path_text(batch.as_ref())?.into_owned(),
        "--".into(),
        plan.target.destination(),
    ]
    .into();
    Ok(Prepared {
        config: command(title, "sftp", args),
        result,
        _assets: vec![batch],
    })
}

fn command(name: String, program: &str, args: Vec<String>) -> RunConfig {
    RunConfig {
        name,
        kind: RunKind::Run,
        program: program.into(),
        args,
        cwd: PathBuf::new(),
        env: [("LC_ALL".into(), "C".into())].into(),
        env_files: Vec::new(),
        inherit_env: true,
    }
}

fn path_text(path: &Path) -> io::Result<std::borrow::Cow<'_, str>> {
    let path = dunce::simplified(path)
        .to_str()
        .ok_or_else(|| io::Error::other("Deployment requires UTF-8 paths."))?;
    #[cfg(windows)]
    return Ok(std::borrow::Cow::Owned(path.replace('\\', "/")));
    #[cfg(not(windows))]
    Ok(std::borrow::Cow::Borrowed(path))
}

pub(super) fn checked_relative(path: &Path, allow_root: bool) -> io::Result<&Path> {
    if (!allow_root && path.as_os_str().is_empty())
        || path.components().any(|part| !matches!(part,
            Component::Normal(name) if !name.eq_ignore_ascii_case(".git") && !name.eq_ignore_ascii_case(".sill")
        ))
    {
        return Err(io::Error::other("Enter a relative path inside the project’s deployable files."));
    }
    Ok(path)
}

fn checked_file(project: &Path, relative: &Path) -> io::Result<PathBuf> {
    let path = project.join(checked_relative(relative, false)?);
    let canonical = path.canonicalize()?;
    if canonical != path || !fs::symlink_metadata(&path)?.is_file() {
        return Err(io::Error::other(format!(
            "Use a regular project file: {}",
            relative.display()
        )));
    }
    Ok(path)
}

fn validate_sync_path(project: &Path, relative: &Path) -> io::Result<()> {
    let path = project.join(checked_relative(relative, true)?);
    if path.canonicalize()? != path || !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::other("Use a regular directory in the project."));
    }
    Ok(())
}

pub(super) fn quote(text: &str) -> io::Result<String> {
    if text
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\\' | '"' | '*' | '?' | '[' | ']'))
    {
        return Err(io::Error::other(
            "Deployment paths cannot contain control characters, quotes, backslashes, or glob characters.",
        ));
    }
    Ok(format!("\"{text}\""))
}

impl Target {
    pub(super) fn validate(&self) -> io::Result<()> {
        let address = |text: &str| {
            !text.is_empty()
                && !text.starts_with('-')
                && text
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'-' | b'_'))
        };
        if self.name.trim().is_empty()
            || !address(&self.host)
            || !self.user.is_empty() && !address(&self.user)
            || self.port == 0
        {
            return Err(io::Error::other(
                "Enter a name, SSH host or alias, optional username, and a valid port.",
            ));
        }
        let path = self.remote_root.as_str();
        if !path.starts_with('/') || path.split('/').any(|part| matches!(part, "." | "..")) {
            return Err(io::Error::other(
                "Enter an absolute remote folder without . or .. segments.",
            ));
        }
        quote(path)?;
        Ok(())
    }

    fn destination(&self) -> String {
        if self.user.is_empty() {
            self.host.clone()
        } else {
            format!("{}@{}", self.user, self.host)
        }
    }

    fn remote(&self, relative: &Path) -> io::Result<String> {
        let mut remote = self.remote_root.trim_end_matches('/').to_owned();
        for part in checked_relative(relative, true)?.components() {
            remote.push('/');
            remote.push_str(
                part.as_os_str()
                    .to_str()
                    .ok_or_else(|| io::Error::other("Deployment requires UTF-8 paths."))?,
            );
        }
        if remote.is_empty() {
            remote.push('/');
        }
        Ok(remote)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn upload_builds_a_scoped_batch_without_contacting_host() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        fs::write(root.join("a b.txt"), "hello")?;
        let target = Target {
            name: "Fixture".into(),
            host: "ssh-fixture".into(),
            user: "sill".into(),
            port: 2222,
            remote_root: "/srv/web root".into(),
        };
        let prepared = prepare(
            &root,
            Plan {
                target,
                operation: Operation::Upload,
                path: PathBuf::new(),
                files: vec!["a b.txt".into()],
            },
            &Settings::default(),
        )?;
        assert_eq!(prepared.config.program, "sftp");
        assert_eq!(
            prepared.config.args.last().map(String::as_str),
            Some("sill@ssh-fixture")
        );
        let batch = fs::read_to_string(&prepared._assets[0])?;
        assert!(batch.starts_with("put "));
        assert!(batch.contains("\"/srv/web root/a b.txt\""));
        assert!(checked_relative(Path::new("../private"), false).is_err());
        assert!(checked_relative(Path::new(".git/config"), false).is_err());
        assert!(quote("payload\nput /private/file").is_err());
        Ok(())
    }
}
