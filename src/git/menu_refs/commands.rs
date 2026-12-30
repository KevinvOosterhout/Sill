use super::super::{
    diff_view::Patch,
    log::Log,
    repository::{self, Repository, Result, command, display_text},
    workflows::{self, Cancellation, Data, Query, execute},
};
use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub(in crate::git) struct Job(Kind);

#[derive(Debug)]
enum Kind {
    Clone {
        source: String,
        directory: PathBuf,
        open: bool,
    },
    Repository {
        anchor: Anchor,
        command: RepoCommand,
    },
}

#[derive(Debug)]
struct Anchor {
    root: PathBuf,
    branch: Option<String>,
    head: Option<String>,
}

#[derive(Debug)]
pub(super) enum RepoCommand {
    Unshallow {
        remote: String,
        expected: String,
    },
    Switch(String),
    TrackRemoteBranch(String),
    NewBranch {
        name: String,
        revision: String,
        switch: bool,
    },
    NewTag {
        name: String,
        revision: String,
        message: String,
    },
    Reset {
        target: String,
        mode: ResetMode,
        review: Option<Box<ResetReview>>,
    },
    NewWorktree {
        directory: PathBuf,
        target: TreeTarget,
        branch: String,
        revision: String,
        open: bool,
    },
    RemoveWorktree(PathBuf),
    RemoteAdd {
        name: String,
        url: String,
    },
    RemoteRename {
        name: String,
        expected: String,
        new_name: String,
    },
    RemoteSetUrl {
        name: String,
        expected: String,
        url: String,
    },
    RemoteRemove {
        name: String,
        expected: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResetMode {
    Soft,
    Mixed,
    Hard,
    Keep,
}

impl ResetMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Soft => "Soft",
            Self::Mixed => "Mixed",
            Self::Hard => "Hard",
            Self::Keep => "Keep",
        }
    }

    pub(super) fn changes_worktree(self) -> bool {
        matches!(self, Self::Hard | Self::Keep)
    }

    fn option(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
            Self::Keep => "--keep",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TreeTarget {
    Detached,
    ExistingBranch,
    NewBranch,
}

pub(super) enum Load {
    Worktrees(PathBuf),
    Remotes(PathBuf),
    ExternalLog(PathBuf),
    ExternalCommit(PathBuf, String),
    Reset(PathBuf, String),
}

pub(super) enum Details {
    Worktrees(Vec<Worktree>),
    Remotes { remotes: Vec<Remote>, shallow: bool },
    Log { root: PathBuf, commits: Log },
    Commit(Patch),
    Reset(ResetReview),
}

#[derive(Debug)]
pub(super) struct ResetReview {
    pub target: String,
    pub status: String,
    head: String,
    destination: String,
    index: Vec<u8>,
    worktree: Vec<u8>,
}

pub(super) struct Worktree {
    pub path: PathBuf,
    pub description: String,
    pub primary: bool,
    pub locked: bool,
}

pub(super) struct Remote {
    pub name: String,
    pub url: String,
}

impl Load {
    pub fn read(self, cancel: &Cancellation) -> Result<Details> {
        match self {
            Self::Worktrees(root) => {
                verify_root(&root)?;
                worktrees(&root, cancel).map(Details::Worktrees)
            }
            Self::Remotes(root) => {
                verify_root(&root)?;
                Ok(Details::Remotes {
                    remotes: remotes(&root, cancel)?,
                    shallow: is_shallow(&root, cancel)?,
                })
            }
            Self::ExternalLog(path) => {
                let root = external_root(&path, cancel)?;
                match workflows::query(&root, &Query::Log(Default::default()), cancel)? {
                    Data::Log(commits) => Ok(Details::Log { root, commits }),
                    _ => Err("Git returned an unexpected log result.".into()),
                }
            }
            Self::Reset(root, target) => {
                verify_root(&root)?;
                reset_review(&root, target, cancel).map(Details::Reset)
            }
            Self::ExternalCommit(root, id) => {
                verify_object_id(&id)?;
                if external_root(&root, cancel)? != root {
                    return Err("The repository changed. Open the log again.".into());
                }
                match workflows::query(&root, &Query::Commit(id), cancel)? {
                    Data::Patch(patch) => Ok(Details::Commit(patch)),
                    _ => Err("Git returned an unexpected commit result.".into()),
                }
            }
        }
    }
}

impl Job {
    pub(super) fn clone_repo(source: String, directory: PathBuf, open: bool) -> Self {
        Self(Kind::Clone {
            source,
            directory,
            open,
        })
    }

    pub(super) fn for_repo(repo: &Repository, command: RepoCommand) -> Self {
        Self(Kind::Repository {
            anchor: Anchor {
                root: repo.root.clone(),
                branch: (!repo.detached).then(|| repo.branch.clone()),
                head: repo.head.clone(),
            },
            command,
        })
    }

    pub(in crate::git) fn changes_worktree(&self) -> bool {
        matches!(
            self.0,
            Kind::Repository {
                command: RepoCommand::Switch(_)
                    | RepoCommand::TrackRemoteBranch(_)
                    | RepoCommand::NewBranch { switch: true, .. }
                    | RepoCommand::Reset {
                        mode: ResetMode::Hard | ResetMode::Keep,
                        ..
                    },
                ..
            }
        )
    }

    pub(in crate::git) fn open_on_success(&self) -> Option<PathBuf> {
        match &self.0 {
            Kind::Clone {
                directory,
                open: true,
                ..
            }
            | Kind::Repository {
                command:
                    RepoCommand::NewWorktree {
                        directory,
                        open: true,
                        ..
                    },
                ..
            } => Some(directory.clone()),
            _ => None,
        }
    }

    pub(in crate::git) fn apply(
        self,
        project: &Path,
        root: Option<&Path>,
        cancel: &Cancellation,
    ) -> Result<String> {
        match self.0 {
            Kind::Clone {
                source, directory, ..
            } => clone_repository(project, &source, &directory, cancel),
            Kind::Repository { anchor, command } => {
                if Some(anchor.root.as_path()) != root {
                    return Err("The Git repository changed. Reopen the menu and retry.".into());
                }
                anchor.apply(command, cancel)
            }
        }
    }
}

impl Anchor {
    fn apply(self, operation: RepoCommand, cancel: &Cancellation) -> Result<String> {
        use RepoCommand::*;
        let root = &self.root;
        match operation {
            Unshallow { remote, expected } => {
                check_remote(root, &remote, &expected, cancel)?;
                if !is_shallow(root, cancel)? {
                    return Err("This repository already has full history.".into());
                }
                run(root, ["fetch", "--unshallow", "--", &remote], cancel)
                    .map_err(|error| hide_credentials(error, &expected))?;
                Ok(format!("Fetched full history from {remote}."))
            }
            Switch(branch) => {
                self.verify_head(cancel)?;
                let reference = branch_ref(root, &branch, cancel)?;
                commit_id(root, &reference, cancel)?;
                run(
                    root,
                    [
                        "switch",
                        "--no-guess",
                        "--no-overwrite-ignore",
                        "--",
                        &branch,
                    ],
                    cancel,
                )?;
                Ok(format!("Switched to {branch}."))
            }
            TrackRemoteBranch(reference) => {
                self.verify_head(cancel)?;
                let label = reference
                    .strip_prefix("refs/remotes/")
                    .ok_or("Choose a remote-tracking branch.")?;
                commit_id(root, &reference, cancel)?;
                run(
                    root,
                    [
                        "switch",
                        "--no-overwrite-ignore",
                        "--track",
                        "--",
                        &reference,
                    ],
                    cancel,
                )?;
                Ok(format!("Checked out {label} as a tracking branch."))
            }
            NewBranch {
                name,
                revision,
                switch,
            } => {
                self.verify_head(cancel)?;
                branch_ref(root, &name, cancel)?;
                if self.head.is_none() && switch && revision == "HEAD" {
                    run(root, ["switch", "--create", &name], cancel)?;
                } else {
                    let id = commit_id(root, &revision, cancel)?;
                    if switch {
                        run(root, ["switch", "--create", &name, &id], cancel)?;
                    } else {
                        run(root, ["branch", "--", &name, &id], cancel)?;
                    }
                }
                Ok(if switch {
                    format!("Switched to new branch {name}.")
                } else {
                    format!("Created branch {name}.")
                })
            }
            NewTag {
                name,
                revision,
                message,
            } => {
                if name.starts_with('-') {
                    return Err("Tag names cannot start with a hyphen.".into());
                }
                run(
                    root,
                    ["check-ref-format", &format!("refs/tags/{name}")],
                    cancel,
                )
                .map_err(|_| "Enter a valid Git tag name.".to_owned())?;
                self.verify_revision(&revision)?;
                let id = commit_id(root, &revision, cancel)?;
                let mut git = command(root);
                git.arg("tag");
                if !message.is_empty() {
                    git.args(["--annotate", "--message", &message]);
                }
                git.args(["--", &name, &id]);
                execute(git, cancel)?;
                Ok(format!("Created tag {name}."))
            }
            Reset {
                target,
                mode,
                review,
            } => {
                self.verify_head(cancel)?;
                let id = commit_id(root, &target, cancel)?;
                if mode == ResetMode::Hard {
                    let review = review.ok_or("Review tracked changes before a hard reset.")?;
                    let current = reset_review(root, target, cancel)?;
                    if current.head != review.head
                        || current.destination != review.destination
                        || current.destination != id
                        || current.index != review.index
                        || current.worktree != review.worktree
                        || current.status != review.status
                    {
                        return Err("HEAD, the destination, or tracked changes changed. Review the reset again.".into());
                    }
                    protect_untracked_files(root, &id, "Hard reset", cancel)?;
                }
                run(
                    root,
                    ["reset", mode.option(), "--no-recurse-submodules", &id, "--"],
                    cancel,
                )?;
                Ok(format!("Reset HEAD to {id}."))
            }
            NewWorktree {
                directory,
                target,
                branch,
                revision,
                ..
            } => {
                check_destination(&directory)?;
                let mut git = command(root);
                git.args(["worktree", "add"]);
                let object = match target {
                    TreeTarget::ExistingBranch => {
                        let reference = branch_ref(root, &branch, cancel)?;
                        commit_id(root, &reference, cancel)?;
                        branch
                    }
                    TreeTarget::Detached | TreeTarget::NewBranch => {
                        self.verify_revision(&revision)?;
                        if target == TreeTarget::NewBranch {
                            branch_ref(root, &branch, cancel)?;
                            git.args(["-b", &branch]);
                        } else {
                            git.arg("--detach");
                        }
                        commit_id(root, &revision, cancel)?
                    }
                };
                git.arg("--").arg(dunce::simplified(&directory)).arg(object);
                execute(git, cancel)?;
                Ok(format!("Created worktree at {}.", directory.display()))
            }
            RemoveWorktree(directory) => {
                let tree = worktrees(root, cancel)?
                    .into_iter()
                    .find(|tree| tree.path == directory);
                if tree.is_none_or(|tree| tree.primary || tree.locked || tree.path == *root) {
                    return Err(
                        "Choose an unlocked linked worktree outside the current project.".into(),
                    );
                }
                let untracked = run(
                    &directory,
                    ["ls-files", "--others", "--directory", "-z"],
                    cancel,
                )?;
                if !untracked.is_empty() {
                    return Err("Move untracked or ignored files out of the worktree before removing its directory.".into());
                }
                run(
                    root,
                    [
                        OsStr::new("worktree"),
                        OsStr::new("remove"),
                        OsStr::new("--"),
                        dunce::simplified(&directory).as_os_str(),
                    ],
                    cancel,
                )?;
                Ok(format!("Removed worktree at {}.", directory.display()))
            }
            RemoteAdd { name, url } => {
                check_remote_name(root, &name, cancel)?;
                run(root, ["remote", "add", "--", &name, &url], cancel)
                    .map_err(|error| hide_credentials(error, &url))?;
                Ok(format!("Added remote {name}."))
            }
            RemoteRename {
                name,
                expected,
                new_name,
            } => {
                check_remote(root, &name, &expected, cancel)?;
                check_remote_name(root, &new_name, cancel)?;
                run(root, ["remote", "rename", "--", &name, &new_name], cancel)?;
                Ok(format!("Renamed remote {name} to {new_name}."))
            }
            RemoteSetUrl {
                name,
                expected,
                url,
            } => {
                check_remote(root, &name, &expected, cancel)?;
                run(root, ["remote", "set-url", "--", &name, &url], cancel)
                    .map_err(|error| hide_credentials(error, &url))?;
                Ok(format!("Updated the fetch URL for {name}."))
            }
            RemoteRemove { name, expected } => {
                check_remote(root, &name, &expected, cancel)?;
                run(root, ["remote", "remove", "--", &name], cancel)?;
                Ok(format!("Removed remote {name}."))
            }
        }
    }

    fn verify_revision(&self, revision: &str) -> Result<()> {
        if revision == "HEAD"
            && (repository::revision(&self.root, "HEAD") != self.head
                || repository::branch_name(&self.root) != self.branch)
        {
            return Err("HEAD changed. Reopen the menu to use the current revision.".into());
        }
        Ok(())
    }

    fn verify_head(&self, cancel: &Cancellation) -> Result<()> {
        self.verify_revision("HEAD")?;
        let path = run(&self.root, ["rev-parse", "--absolute-git-dir"], cancel)?;
        if repository::detect_operation(Path::new(&path_from_line(&path))).is_some() {
            return Err("Finish the current Git operation first.".into());
        }
        Ok(())
    }
}

fn clone_repository(
    project: &Path,
    source: &str,
    directory: &Path,
    cancel: &Cancellation,
) -> Result<String> {
    check_destination(directory)?;
    let mut git = command(project);
    git.args([
        "-c",
        "protocol.ext.allow=never",
        "clone",
        "--no-hardlinks",
        "--",
        source,
    ])
    .arg(dunce::simplified(directory));
    execute(git, cancel).map_err(|error| hide_credentials(error, source))?;
    Ok(format!("Cloned repository to {}.", directory.display()))
}

fn check_destination(directory: &Path) -> Result<()> {
    if !directory.is_absolute() || directory.file_name().is_none() {
        return Err("Choose a destination directory with a name.".into());
    }
    match fs::symlink_metadata(directory) {
        Ok(metadata) if metadata.is_dir() => {
            if fs::read_dir(directory)
                .map_err(|error| error.to_string())?
                .next()
                .is_some()
            {
                return Err("Choose a new or empty destination directory.".into());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Ok(_) => return Err("The destination is already used by a file or symbolic link.".into()),
        Err(error) => return Err(error.to_string()),
    }
    Ok(())
}

fn run(
    root: &Path,
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    cancel: &Cancellation,
) -> Result<Vec<u8>> {
    let mut git = command(root);
    git.arg("--literal-pathspecs")
        .args(["-c", "protocol.ext.allow=never"])
        .args(arguments);
    execute(git, cancel)
}

fn commit_id(root: &Path, target: &str, cancel: &Cancellation) -> Result<String> {
    let name = format!("{target}^{{commit}}");
    let bytes = run(
        root,
        ["rev-parse", "--verify", "--end-of-options", &name],
        cancel,
    )?;
    let id = display_text(&bytes).trim().to_owned();
    verify_object_id(&id)?;
    Ok(id)
}

fn verify_object_id(id: &str) -> Result<()> {
    if matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err("Couldn’t read a Git commit ID.".into())
    }
}

fn branch_ref(root: &Path, branch: &str, cancel: &Cancellation) -> Result<String> {
    let reference = format!("refs/heads/{branch}");
    if branch.starts_with('-') || branch == "HEAD" || branch.is_empty() {
        return Err("Enter a valid Git branch name.".into());
    }
    run(root, ["check-ref-format", &reference], cancel)
        .map_err(|_| "Enter a valid Git branch name.".to_owned())?;
    Ok(reference)
}

fn reset_review(root: &Path, target: String, cancel: &Cancellation) -> Result<ResetReview> {
    let head = commit_id(root, "HEAD", cancel)?;
    let destination = commit_id(root, &target, cancel)?;
    let status = run(
        root,
        ["status", "--porcelain=v1", "--untracked-files=no"],
        cancel,
    )?;
    let options = [
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
    ];
    let worktree = run(root, ["diff"].into_iter().chain(options), cancel)?;
    let index = run(
        root,
        ["diff", "--cached"]
            .into_iter()
            .chain(options)
            .chain([&*head]),
        cancel,
    )?;
    if [&status, &index, &worktree]
        .iter()
        .any(|bytes| bytes.ends_with(b"[Output limited to 512 KiB.]\n"))
    {
        return Err("Too many changes to review for a hard reset. Commit or shelve some changes and try again.".into());
    }
    Ok(ResetReview {
        target,
        status: display_text(&status),
        head,
        destination,
        index,
        worktree,
    })
}

pub(in crate::git) fn protect_untracked_files(
    root: &Path,
    target: &str,
    operation: &str,
    cancel: &Cancellation,
) -> Result<()> {
    let index_changes = run(
        root,
        [
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "-z",
            target,
            "--",
        ],
        cancel,
    )?;
    let worktree_changes = run(
        root,
        ["diff", "--name-only", "--no-renames", "-z", "--"],
        cancel,
    )?;
    if index_changes.is_empty() && worktree_changes.is_empty() {
        return Ok(());
    }
    let untracked = run(root, ["ls-files", "--others", "--directory", "-z"], cancel)?;
    if untracked.is_empty() {
        return Ok(());
    }
    if ![&index_changes, &worktree_changes, &untracked]
        .iter()
        .all(|bytes| terminated_records(bytes))
    {
        return Err(format!(
            "Too many paths to check for {operation}. Move untracked or ignored files aside and retry."
        ));
    }
    let paths = nul_records(&index_changes)
        .chain(nul_records(&worktree_changes))
        .collect::<std::collections::BTreeSet<_>>();
    for entry in nul_records(&untracked) {
        let directory = entry.ends_with(b"/");
        let file = entry.strip_suffix(b"/").unwrap_or(entry);
        let path_prefix = [file, b"/"].concat();
        let shares_path = paths.contains(file)
            || file
                .iter()
                .enumerate()
                .any(|(index, &byte)| byte == b'/' && paths.contains(&file[..index]));
        let mut related_descendants = paths
            .range::<[u8], _>((
                std::ops::Bound::Included(path_prefix.as_slice()),
                std::ops::Bound::Unbounded,
            ))
            .take_while(|path| path.starts_with(&path_prefix));
        let blocked_descendant =
            related_descendants.any(|path| !directory || obstructed_descendant(root, file, path));
        if shares_path || blocked_descendant {
            return Err(format!(
                "{operation} would overwrite the untracked or ignored path {}. Move it aside and retry.",
                decode_path(file).to_string_lossy()
            ));
        }
    }
    Ok(())
}

fn obstructed_descendant(root: &Path, directory: &[u8], path: &[u8]) -> bool {
    let directory = root.join(decode_path(directory));
    let target = root.join(decode_path(path));
    target
        .ancestors()
        .take_while(|path| *path != directory)
        .any(|path| match fs::symlink_metadata(path) {
            Ok(metadata) => path == target || !metadata.is_dir(),
            Err(error) => !matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ),
        })
}

// The bounded Git worker appends a visible truncation marker to oversized output.
fn terminated_records(bytes: &[u8]) -> bool {
    bytes.is_empty() || bytes.last() == Some(&0)
}

fn nul_records(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|&byte| byte == 0)
        .filter(|record| !record.is_empty())
}

fn external_root(directory: &Path, cancel: &Cancellation) -> Result<PathBuf> {
    let directory = directory
        .canonicalize()
        .map_err(|error| format!("Couldn’t open {}. {error}", directory.display()))?;
    let bare = run(&directory, ["rev-parse", "--is-bare-repository"], cancel)?;
    if bare.starts_with(b"true") {
        let git_dir = run(&directory, ["rev-parse", "--absolute-git-dir"], cancel)?;
        return Ok(PathBuf::from(path_from_line(&git_dir)));
    }
    repository::discover(&directory)?
        .ok_or_else(|| "Choose a directory in a Git repository.".into())
}

fn verify_root(root: &Path) -> Result<()> {
    if repository::discover(root)?.as_deref() == Some(root) {
        Ok(())
    } else {
        Err("The Git repository changed. Reopen the menu and retry.".into())
    }
}

fn worktrees(root: &Path, cancel: &Cancellation) -> Result<Vec<Worktree>> {
    let output = run(root, ["worktree", "list", "--porcelain", "-z"], cancel)?;
    if !terminated_records(&output) {
        return Err("That repository has too many worktrees to list.".into());
    }
    let mut trees = Vec::new();
    for field in output.split(|&byte| byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            let path = crate::project::from_tool_path(PathBuf::from(decode_path(path)));
            trees.push(Worktree {
                path,
                description: String::new(),
                primary: trees.is_empty(),
                locked: false,
            });
        } else if let Some(tree) = trees.last_mut() {
            if let Some(branch) = field.strip_prefix(b"branch refs/heads/") {
                tree.description = display_text(branch);
            } else if field == b"detached" {
                tree.description = "Detached HEAD".into();
            } else if field == b"bare" {
                tree.description = "Bare repository".into();
            } else if field == b"locked" || field.starts_with(b"locked ") {
                tree.locked = true;
                tree.description.push_str(" (locked)");
            } else if field == b"prunable" || field.starts_with(b"prunable ") {
                tree.description.push_str(" (missing)");
            }
        }
    }
    if let Some(main) = trees.first_mut() {
        main.description.push_str(" (main)");
    }
    Ok(trees)
}

fn remotes(root: &Path, cancel: &Cancellation) -> Result<Vec<Remote>> {
    let output = run(root, ["remote", "--verbose"], cancel)?;
    let text = display_text(&output);
    if text.ends_with("[Output limited to 512 KiB.]\n") {
        return Err("That repository has too many remotes to list.".into());
    }
    let mut remotes = Vec::new();
    for line in text.lines() {
        if let Some((name, url)) = line
            .strip_suffix(" (fetch)")
            .and_then(|line| line.split_once('\t'))
            && remotes
                .last()
                .is_none_or(|remote: &Remote| remote.name != name)
        {
            remotes.push(Remote {
                name: name.into(),
                url: url.into(),
            });
        }
    }
    Ok(remotes)
}

fn check_remote(root: &Path, name: &str, expected: &str, cancel: &Cancellation) -> Result<()> {
    check_remote_name(root, name, cancel)?;
    let bytes = run(root, ["remote", "get-url", "--", name], cancel)?;
    if display_text(&bytes).trim_end_matches(['\r', '\n']) == expected {
        Ok(())
    } else {
        Err("The remote URL changed. Reopen the menu and retry.".into())
    }
}

fn check_remote_name(root: &Path, name: &str, cancel: &Cancellation) -> Result<()> {
    if name.is_empty() || name.starts_with('-') {
        return Err("Enter a valid Git remote name.".into());
    }
    run(
        root,
        ["check-ref-format", &format!("refs/remotes/{name}/test")],
        cancel,
    )
    .map_err(|_| "Enter a valid Git remote name.".to_owned())?;
    Ok(())
}

fn is_shallow(root: &Path, cancel: &Cancellation) -> Result<bool> {
    run(root, ["rev-parse", "--is-shallow-repository"], cancel)
        .map(|output| output.starts_with(b"true"))
}

impl Remote {
    pub(super) fn display_url(&self) -> std::borrow::Cow<'_, str> {
        match password_credentials(&self.url) {
            Some(credentials) => self.url.replace(credentials, "[credentials]").into(),
            None => self.url.as_str().into(),
        }
    }
}

fn hide_credentials(error: String, url: &str) -> String {
    if let Some(credentials) = password_credentials(url) {
        error.replace(credentials, "[credentials]")
    } else {
        error
    }
}

fn password_credentials(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let (credentials, _) = authority.rsplit_once('@')?;
    let (_, password) = credentials.split_once(':')?;
    (!password.is_empty()).then_some(credentials)
}

fn path_from_line(bytes: &[u8]) -> OsString {
    decode_path(bytes.strip_suffix(b"\n").unwrap_or(bytes))
}

fn decode_path(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        OsStr::from_bytes(bytes).to_os_string()
    }
    #[cfg(not(unix))]
    {
        OsString::from(String::from_utf8_lossy(bytes).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    struct TestRepo {
        directory: tempfile::TempDir,
        root: PathBuf,
    }

    impl TestRepo {
        fn new() -> io::Result<Self> {
            let directory = tempfile::tempdir()?;
            let root = directory.path().canonicalize()?.join("repo");
            fs::create_dir(&root)?;
            let repo = Self { directory, root };
            repo.git(&["init", "-b", "base"]);
            repo.git(&["config", "user.name", "Sill Test"]);
            repo.git(&["config", "user.email", "sill@example.invalid"]);
            repo.git(&["config", "commit.gpgsign", "false"]);
            repo.git(&["config", "tag.gpgsign", "false"]);
            repo.git(&["config", "core.autocrlf", "false"]);
            repo.git(&["commit", "--allow-empty", "--message", "Initial"]);
            Ok(repo)
        }

        fn git(&self, arguments: &[&str]) {
            let output = command(&self.root).args(arguments).output().unwrap();
            assert!(output.status.success(), "{}", repository::failure(&output));
        }

        fn repo(&self) -> Repository {
            repository::snapshot(&self.root).unwrap().unwrap()
        }

        fn job(&self, operation: RepoCommand) -> Result<String> {
            Job::for_repo(&self.repo(), operation).apply(
                &self.root,
                Some(&self.root),
                &Cancellation::default(),
            )
        }

        fn sibling(&self, name: &str) -> PathBuf {
            self.directory.path().canonicalize().unwrap().join(name)
        }
    }

    #[test]
    fn branch_tag_worktree_and_clone_use_the_selected_repository() -> io::Result<()> {
        let repo = TestRepo::new()?;
        let initial = repo.repo().head.unwrap();
        repo.job(RepoCommand::NewBranch {
            name: "work".into(),
            revision: "HEAD".into(),
            switch: false,
        })
        .unwrap();
        repo.job(RepoCommand::NewTag {
            name: "release".into(),
            revision: "HEAD".into(),
            message: "Ready for review".into(),
        })
        .unwrap();

        let existing = repo.sibling("existing worktree");
        repo.job(RepoCommand::NewWorktree {
            directory: existing.clone(),
            target: TreeTarget::ExistingBranch,
            branch: "work".into(),
            revision: "HEAD".into(),
            open: false,
        })
        .unwrap();
        assert_eq!(repository::branch_name(&existing).as_deref(), Some("work"));
        let worktrees = worktrees(&repo.root, &Cancellation::default()).unwrap();
        assert!(
            worktrees
                .iter()
                .any(|tree| tree.path == existing && !tree.primary)
        );
        fs::write(existing.join("notes.txt"), "keep")?;
        assert!(
            repo.job(RepoCommand::RemoveWorktree(existing.clone()))
                .is_err()
        );
        assert_eq!(fs::read_to_string(existing.join("notes.txt"))?, "keep");
        fs::remove_file(existing.join("notes.txt"))?;
        repo.job(RepoCommand::RemoveWorktree(existing.clone()))
            .unwrap();
        assert!(!existing.exists());

        let new_tree = repo.sibling("new-worktree");
        repo.job(RepoCommand::NewWorktree {
            directory: new_tree.clone(),
            target: TreeTarget::NewBranch,
            branch: "new-branch".into(),
            revision: "release".into(),
            open: false,
        })
        .unwrap();
        assert_eq!(
            repository::branch_name(&new_tree).as_deref(),
            Some("new-branch")
        );
        assert_eq!(
            repository::revision(&new_tree, "HEAD"),
            Some(initial.clone())
        );

        let destination = repo.sibling("clone");
        let clone = || {
            Job::clone_repo(
                dunce::simplified(&repo.root).to_string_lossy().into_owned(),
                destination.clone(),
                true,
            )
        };
        assert_eq!(clone().open_on_success(), Some(destination.clone()));
        clone()
            .apply(&repo.root, None, &Cancellation::default())
            .unwrap();
        assert_eq!(
            repository::revision(&destination, "HEAD"),
            Some(initial.clone())
        );
        fs::write(destination.join("saved.txt"), "user data")?;
        assert!(
            clone()
                .apply(&repo.root, None, &Cancellation::default())
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(destination.join("saved.txt"))?,
            "user data"
        );

        let details = Load::ExternalLog(destination.clone())
            .read(&Cancellation::default())
            .unwrap();
        let Details::Log { root, commits } = details else {
            panic!("expected Git log");
        };
        assert_eq!(root, destination);
        assert!(commits.rows.iter().any(|row| row.id == initial));
        let detail = Load::ExternalCommit(root, initial)
            .read(&Cancellation::default())
            .unwrap();
        assert!(matches!(detail, Details::Commit(text) if text.text().contains("Initial")));
        Ok(())
    }

    #[test]
    fn remote_edits_and_unshallow_keep_the_configured_remote_identity() -> io::Result<()> {
        let repo = TestRepo::new()?;
        repo.git(&["commit", "--allow-empty", "--message", "Second"]);
        let url = crate::lsp::file_uri(&repo.root).unwrap();
        let shallow = repo.sibling("shallow");
        let shallow_str = dunce::simplified(&shallow).to_string_lossy();
        repo.git(&["clone", "--depth", "1", "--", &url, &shallow_str]);
        let cancel = Cancellation::default();
        assert!(is_shallow(&shallow, &cancel).unwrap());

        let branch = repository::snapshot(&shallow).unwrap().unwrap();
        Job::for_repo(
            &branch,
            RepoCommand::Unshallow {
                remote: "origin".into(),
                expected: url.clone(),
            },
        )
        .apply(&shallow, Some(&shallow), &cancel)
        .unwrap();
        assert!(!is_shallow(&shallow, &cancel).unwrap());

        repo.job(RepoCommand::RemoteAdd {
            name: "upstream".into(),
            url: url.clone(),
        })
        .unwrap();
        repo.job(RepoCommand::RemoteRename {
            name: "upstream".into(),
            expected: url.clone(),
            new_name: "test".into(),
        })
        .unwrap();
        let new_url = crate::lsp::file_uri(&shallow).unwrap();
        repo.job(RepoCommand::RemoteSetUrl {
            name: "test".into(),
            expected: url.clone(),
            url: new_url.clone(),
        })
        .unwrap();
        assert!(
            repo.job(RepoCommand::RemoteRemove {
                name: "test".into(),
                expected: url
            })
            .is_err()
        );
        repo.job(RepoCommand::RemoteRemove {
            name: "test".into(),
            expected: new_url,
        })
        .unwrap();
        assert!(remotes(&repo.root, &cancel).unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn reset_revalidates_head_reviewed_edits_and_untracked_paths() -> io::Result<()> {
        let repo = TestRepo::new()?;
        let cancel = Cancellation::default();
        fs::write(repo.root.join(".gitignore"), "private.txt\n")?;
        repo.git(&["add", ".gitignore"]);
        repo.git(&["commit", "-m", "Ignore a local file"]);
        let protected_base = repo.repo().head.unwrap();

        fs::write(repo.root.join("private.txt"), "published")?;
        repo.git(&["add", "--force", "private.txt"]);
        repo.git(&["commit", "-m", "Add private file to history"]);
        let target = repo.repo().head.unwrap();
        let hard_reset = || RepoCommand::Reset {
            target: target.clone(),
            mode: ResetMode::Hard,
            review: Some(Box::new(
                reset_review(&repo.root, target.clone(), &cancel).unwrap(),
            )),
        };
        let stale = Job::for_repo(&repo.repo(), hard_reset());
        repo.git(&["reset", "--hard", &protected_base]);
        assert!(stale.apply(&repo.root, Some(&repo.root), &cancel).is_err());

        fs::write(repo.root.join("private.txt"), "keep ignored content")?;
        assert!(repo.job(hard_reset()).unwrap_err().contains("ignored path"));
        assert_eq!(
            fs::read_to_string(repo.root.join("private.txt"))?,
            "keep ignored content"
        );
        fs::remove_file(repo.root.join("private.txt"))?;

        fs::write(repo.root.join(".gitignore"), "reviewed draft")?;
        let reviewed = hard_reset();
        fs::write(repo.root.join(".gitignore"), "updated since review")?;
        assert!(repo.job(reviewed).is_err());
        assert_eq!(
            fs::read_to_string(repo.root.join(".gitignore"))?,
            "updated since review"
        );

        fs::write(repo.root.join("notes.txt"), "keep untracked content")?;
        repo.job(hard_reset()).unwrap();
        assert_eq!(repository::revision(&repo.root, "HEAD"), Some(target));
        assert_eq!(
            fs::read_to_string(repo.root.join("notes.txt"))?,
            "keep untracked content"
        );
        assert_eq!(
            fs::read_to_string(repo.root.join(".gitignore"))?,
            "private.txt\n"
        );
        Ok(())
    }
}
