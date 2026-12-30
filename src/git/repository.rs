use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use super::merge::{self, Resolution};
use super::workflows::{
    self, Cancellation, Network, NetworkResult, PullReview, Rebase, Review, Stash,
};

pub(super) type Result<T> = std::result::Result<T, String>;
const MAX_PREVIEW_BYTES: usize = 256 * 1024;
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Side {
    Current,
    Incoming,
}

impl Side {
    fn stage(self) -> usize {
        match self {
            Self::Current => 2,
            Self::Incoming => 3,
        }
    }

    fn checkout_option(self) -> &'static str {
        match self {
            Self::Current => "--ours",
            Self::Incoming => "--theirs",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum ChangeKind {
    Staged,
    Working,
    Conflict,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct Selection {
    pub path: PathBuf,
    pub kind: ChangeKind,
}

pub(super) struct Entry {
    pub path: PathBuf,
    index: u8,
    worktree: u8,
}

impl Entry {
    pub fn status(&self, kind: ChangeKind) -> u8 {
        match kind {
            ChangeKind::Staged => self.index,
            ChangeKind::Working => self.worktree,
            ChangeKind::Conflict => b'U',
        }
    }

    pub fn includes(&self, kind: ChangeKind) -> bool {
        let conflict = matches!(
            [self.index, self.worktree],
            [b'D', b'D']
                | [b'A', b'U']
                | [b'U', b'D']
                | [b'U', b'A']
                | [b'D', b'U']
                | [b'A', b'A']
                | [b'U', b'U']
        );
        match kind {
            ChangeKind::Conflict => conflict,
            ChangeKind::Staged => !conflict && !matches!(self.index, b' ' | b'?' | b'!'),
            ChangeKind::Working => !conflict && !matches!(self.worktree, b' ' | b'!'),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

pub(super) struct Repository {
    pub root: PathBuf,
    pub branch: String,
    pub detached: bool,
    pub branches: Vec<String>,
    pub entries: Vec<Entry>,
    pub operation: Option<Operation>,
    pub rebase_editing: bool,
    pub head: Option<String>,
    pub remotes: Vec<String>,
    pub upstream: Option<String>,
    pub push_target: Option<String>,
}

impl Repository {
    pub fn includes(&self, selection: &Selection) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.path == selection.path && entry.includes(selection.kind))
    }

    pub fn contains_kind(&self, kind: ChangeKind) -> bool {
        self.entries.iter().any(|entry| entry.includes(kind))
    }
}

pub(super) enum Preview {
    Diff(Diff),
    Conflict(Conflict),
    Unavailable(String),
}

#[derive(Debug)]
pub(super) struct Diff {
    pub patch: super::diff_view::Patch,
    pub hunks: Vec<Hunk>,
}

#[derive(Clone, Debug)]
pub(super) struct Hunk {
    pub title: String,
    patch: String,
}

#[derive(Debug)]
pub(super) struct Conflict {
    pub base: Option<String>,
    pub current: Option<String>,
    pub incoming: Option<String>,
    pub working: Option<String>,
    pub stages: [Option<String>; 4],
}

#[derive(Debug)]
pub(super) enum Mutation {
    Initialize,
    Stage(PathBuf),
    StageSelected(Vec<PathBuf>),
    StageAll,
    Unstage(PathBuf),
    UnstageSelected(Vec<PathBuf>),
    UnstageAll,
    Commit(String),
    CommitGroup(Box<super::groups::GroupCommit>),
    CommitAndPush {
        message: String,
        branch: String,
    },
    Switch(String),
    Merge(String),
    Resolve(PathBuf, Side),
    StageResolution(PathBuf),
    Continue(Operation),
    Abort(Operation),
    SkipRebase,
    AmendRebase(String),
    Patch(Selection, Hunk),
    RollbackBlock {
        selection: Selection,
        hunk: Hunk,
        head: String,
    },
    ResolveText(Box<Resolution>),
    Network(Network),
    Stash(Stash),
    Rebase(Rebase),
    Review(Review),
    MenuRefs(super::menu_refs::Job),
    MenuChanges(super::menu_changes::Job),
    MenuHistory(super::menu_history::Job),
    MenuOperation(super::menu_operations::Job),
}

pub(super) struct MutationResult {
    pub disk_changed: bool,
    pub message: Result<String>,
    pub pull_review: Option<PullReview>,
}

pub(super) fn discover(root: &Path) -> Result<Option<PathBuf>> {
    let output = git(root, ["rev-parse", "--show-toplevel"])?;
    if output.status.success() {
        let path = PathBuf::from(path_string(git_line(&output.stdout)));
        return Ok(Some(fs::canonicalize(&path).unwrap_or(path)));
    }
    let failure = failure(&output);
    if failure.contains("not a git repository") {
        Ok(None)
    } else {
        Err(failure)
    }
}

pub(super) fn snapshot(root: &Path) -> Result<Option<Repository>> {
    let Some(root) = discover(root)? else {
        return Ok(None);
    };
    let symbolic = git(&root, ["symbolic-ref", "--quiet", "HEAD"])?;
    let detached = !symbolic.status.success();
    let branch = if detached {
        let head = checked(git(&root, ["rev-parse", "--short", "HEAD"])?)?;
        format!("Detached at {}", display_text(&head).trim_end())
    } else {
        let name = git_line(&symbolic.stdout);
        display_text(name.strip_prefix(b"refs/heads/").unwrap_or(name))
    };
    let refs = checked(git(
        &root,
        [
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname:lstrip=2)",
            "refs/heads/",
        ],
    )?)?;
    let branches = display_text(&refs).lines().map(str::to_owned).collect();
    let status = checked(git(
        &root,
        [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ],
    )?)?;
    let entries = parse_status(&status);
    let git_dir = git_dir(&root)?;
    let operation = detect_operation(&git_dir);
    let rebase_editing =
        operation == Some(Operation::Rebase) && git_dir.join("rebase-merge/amend").is_file();
    let head = revision(&root, "HEAD");
    let remotes = display_text(&checked(git(&root, ["remote"])?)?)
        .lines()
        .map(str::to_owned)
        .collect();
    let upstream = (!detached)
        .then(|| configured_branch_field(&root, &branch, "remote"))
        .flatten()
        .filter(|remote| remote != ".");
    let push_target = upstream.as_ref().and_then(|_| {
        configured_branch_field(&root, &branch, "merge")
            .filter(|target| target.starts_with("refs/heads/"))
    });
    Ok(Some(Repository {
        root,
        branch,
        detached,
        branches,
        entries,
        operation,
        rebase_editing,
        head,
        remotes,
        upstream,
        push_target,
    }))
}

pub(super) fn configured_branch_field(root: &Path, branch: &str, field: &str) -> Option<String> {
    let name = format!("branch.{branch}.{field}");
    let output = checked(git(root, ["config", "--get", &name]).ok()?).ok()?;
    Some(display_text(git_line(&output)))
}

fn git_dir(root: &Path) -> Result<PathBuf> {
    let bytes = checked(git(root, ["rev-parse", "--absolute-git-dir"])?)?;
    Ok(PathBuf::from(path_string(git_line(&bytes))))
}

pub(super) fn current_operation(root: &Path) -> Result<Option<Operation>> {
    Ok(detect_operation(&git_dir(root)?))
}

pub(super) fn delete_temporary_ref(root: &Path, reference: &str) -> Result<()> {
    checked(git(root, ["update-ref", "-d", reference])?).map(|_| ())
}

fn parse_status(status: &[u8]) -> Vec<Entry> {
    status
        .split(|byte| *byte == 0)
        .filter(|record| record.len() > 3 && record[2] == b' ')
        .map(|record| Entry {
            index: record[0],
            worktree: record[1],
            path: PathBuf::from(path_string(&record[3..])),
        })
        .collect()
}

pub(super) fn detect_operation(git_dir: &Path) -> Option<Operation> {
    if git_dir.join("rebase-merge").is_dir() || git_dir.join("rebase-apply/rebasing").is_file() {
        Some(Operation::Rebase)
    } else if git_dir.join("MERGE_HEAD").is_file() {
        Some(Operation::Merge)
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some(Operation::CherryPick)
    } else if git_dir.join("REVERT_HEAD").is_file() {
        Some(Operation::Revert)
    } else {
        None
    }
}

pub(super) fn preview(repo: &Repository, selection: &Selection) -> Preview {
    match read_preview(repo, selection) {
        Ok(preview) => preview,
        Err(message) => Preview::Unavailable(message),
    }
}

fn read_preview(repo: &Repository, selection: &Selection) -> Result<Preview> {
    let path = selection.path.as_os_str();
    if selection.kind == ChangeKind::Conflict {
        let stages = unmerged_stages(&repo.root, path)?;
        return Ok(Preview::Conflict(Conflict {
            base: read_stage(&repo.root, &stages[1])?,
            current: read_stage(&repo.root, &stages[2])?,
            incoming: read_stage(&repo.root, &stages[3])?,
            working: conflict_working_text(&repo.root, &selection.path).ok(),
            stages,
        }));
    }
    if repo
        .entries
        .iter()
        .any(|entry| entry.path == selection.path && entry.worktree == b'?')
    {
        return Ok(Preview::Diff(Diff {
            patch: super::diff_view::Patch::new(untracked_diff(&repo.root, &selection.path)?),
            hunks: vec![],
        }));
    }
    let bytes = tracked_diff(&repo.root, selection)?;
    let hunks = if bytes.len() <= MAX_PREVIEW_BYTES {
        std::str::from_utf8(&bytes).map_or_else(|_| vec![], split_hunks)
    } else {
        vec![]
    };
    Ok(Preview::Diff(Diff {
        patch: super::diff_view::Patch::new(preview_string(bytes)),
        hunks,
    }))
}

fn tracked_diff(root: &Path, selection: &Selection) -> Result<Vec<u8>> {
    capped_git(
        root,
        [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--full-index",
            "--no-indent-heuristic",
            "--diff-algorithm=myers",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=3",
        ]
        .into_iter()
        .chain((selection.kind == ChangeKind::Staged).then_some("--cached"))
        .chain(["--"])
        .map(OsStr::new)
        .chain([selection.path.as_os_str()]),
    )
}

fn split_hunks(diff: &str) -> Vec<Hunk> {
    let mut headers = diff.split_inclusive('\n');
    let valid_header = headers
        .next()
        .is_some_and(|line| line.starts_with("diff --git "))
        && headers
            .next()
            .is_some_and(|line| line.starts_with("index "))
        && headers
            .next()
            .is_some_and(|line| line.starts_with("--- ") && line != "--- /dev/null\n")
        && headers
            .next()
            .is_some_and(|line| line.starts_with("+++ ") && line != "+++ /dev/null\n");
    if !valid_header {
        return vec![];
    }
    let starts: Vec<_> = diff
        .match_indices("\n@@ ")
        .map(|(index, _)| index + 1)
        .collect();
    let Some(&first) = starts.first() else {
        return vec![];
    };
    let header = &diff[..first];
    starts
        .iter()
        .copied()
        .zip(starts.iter().copied().skip(1).chain([diff.len()]))
        .map(|(start, end)| Hunk {
            title: diff[start..end].lines().next().unwrap_or_default().into(),
            patch: format!("{header}{}", &diff[start..end]),
        })
        .collect()
}

fn validate_hunk(root: &Path, selection: &Selection, hunk: &Hunk) -> Result<()> {
    ensure_merged(root, &selection.path)?;
    let bytes = tracked_diff(root, selection)?;
    let current = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
    // The full patch header includes the index and working blob IDs.
    if bytes.len() > MAX_PREVIEW_BYTES
        || !split_hunks(current)
            .iter()
            .any(|entry| entry.patch == hunk.patch)
    {
        return Err("The diff has changed. Select the block again after it refreshes.".into());
    }
    Ok(())
}

fn apply_hunk(root: &Path, selection: &Selection, hunk: &Hunk) -> Result<String> {
    validate_hunk(root, selection, hunk)?;
    let mut child = run(command(root)
        .args(["apply", "--cached", "--whitespace=nowarn"])
        .args((selection.kind == ChangeKind::Staged).then_some("--reverse"))
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn())?;
    let wrote = child
        .stdin
        .take()
        .expect("piped input")
        .write_all(hunk.patch.as_bytes());
    checked(run(child.wait_with_output())?)?;
    run(wrote)?;
    Ok(match selection.kind {
        ChangeKind::Staged => "Unstaged hunk.",
        _ => "Staged hunk.",
    }
    .into())
}

fn rollback_block(
    root: &Path,
    selection: &Selection,
    hunk: &Hunk,
    head: &str,
    cancel: &Cancellation,
) -> Result<String> {
    let git_dir = checked(git(root, ["rev-parse", "--absolute-git-dir"])?)?;
    let git_dir = path_from_git(git_line(&git_dir))?;
    let validate = || {
        if detect_operation(&git_dir).is_some() || revision(root, "HEAD").as_deref() != Some(head) {
            return Err(
                "The Git operation or current commit changed. Review the diff again.".into(),
            );
        }
        validate_hunk(root, selection, hunk)
    };
    validate()?;
    let staged = selection.kind == ChangeKind::Staged;
    if staged {
        // Git apply --index also checks the index's cached worktree metadata.
        // Refresh it so an externally rewritten file with identical content can be used.
        let mut git = command(root);
        git.args([
            "update-index",
            "-q",
            "--ignore-submodules",
            "--unmerged",
            "--refresh",
        ]);
        workflows::execute(git, cancel)?;
    }
    let build_apply = |path: &Path, check: bool| {
        let mut git = command(root);
        git.args(["apply", "--reverse", "--whitespace=nowarn"])
            .args(staged.then_some("--index"))
            .args(check.then_some("--check"))
            .arg("--")
            .arg(path);
        git
    };

    let mut backup = run(tempfile::Builder::new()
        .prefix("sill-rollback-")
        .suffix(".patch")
        .tempfile_in(&git_dir))?;
    run(backup.write_all(hunk.patch.as_bytes()))?;
    run(backup.as_file().sync_all())?;
    workflows::execute(build_apply(backup.path(), true), cancel).map_err(|error| {
        if staged {
            format!("{error} The file and its staged version must match. Review or unstage the block before rolling it back.")
        } else {
            error
        }
    })?;
    validate()?;
    let (_, backup_path) = backup.keep().map_err(|error| error.to_string())?;
    workflows::execute(build_apply(&backup_path, false), cancel).map_err(|error| {
        format!(
            "{error}
Review the current file before retrying. Backup patch: {}",
            backup_path.display()
        )
    })?;
    Ok(format!(
        "Rolled back block. Backup patch: {}",
        backup_path.display()
    ))
}

fn conflict_working_text(root: &Path, path: &Path) -> Result<String> {
    let path = root.join(path);
    let can_read = fs::symlink_metadata(&path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= MAX_PREVIEW_BYTES as u64)
        && path.canonicalize().is_ok_and(|actual| actual == path);
    if !can_read {
        return Err("The merge editor requires a regular text file under 256 KiB.".into());
    }
    let mut bytes = vec![];
    run(fs::File::open(path).and_then(|file| {
        file.take((MAX_PREVIEW_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
    }))?;
    if bytes.len() > MAX_PREVIEW_BYTES || bytes.contains(&0) {
        return Err("The merge editor requires a regular text file under 256 KiB.".into());
    }
    String::from_utf8(bytes).map_err(|_| "The merge editor requires UTF-8 text.".into())
}

fn untracked_diff(root: &Path, path: &Path) -> Result<String> {
    let absolute_path = root.join(path);
    let metadata = fs::symlink_metadata(&absolute_path).map_err(|error| error.to_string())?;
    if metadata.is_symlink() {
        let target = fs::read_link(absolute_path).map_err(|error| error.to_string())?;
        return Ok(format!("+{}", target.display()));
    }
    if !metadata.is_file() {
        return Ok("No text preview available for this path.".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(absolute_path)
        .and_then(|file| {
            file.take((MAX_PREVIEW_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| error.to_string())?;
    if bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err_and(|error| error.error_len().is_some())
    {
        return Ok("Binary file".into());
    }
    let text = preview_string(bytes);
    if text.is_empty() {
        return Ok("Empty file".into());
    }
    Ok(text.lines().map(|line| format!("+{line}\n")).collect())
}

pub(super) fn mutate(
    project: &Path,
    root: Option<&Path>,
    action: Mutation,
    cancel: &Cancellation,
) -> MutationResult {
    let disk_maybe_changed = match &action {
        Mutation::MenuRefs(job) => job.changes_worktree(),
        Mutation::MenuChanges(job) => job.changes_worktree(),
        Mutation::MenuHistory(job) => job.changes_worktree(),
        Mutation::MenuOperation(job) => job.changes_worktree(),
        _ => matches!(
            action,
            Mutation::Switch(..)
                | Mutation::Merge(..)
                | Mutation::Resolve(..)
                | Mutation::Continue(..)
                | Mutation::Abort(..)
                | Mutation::SkipRebase
                | Mutation::ResolveText(..)
                | Mutation::RollbackBlock { .. }
                | Mutation::Network(Network::Pull { .. } | Network::IntegratePull(..))
                | Mutation::Stash(
                    Stash::Save { .. }
                        | Stash::SavePaths { .. }
                        | Stash::SaveStaged { .. }
                        | Stash::Apply { .. }
                )
                | Mutation::Rebase(..)
        ),
    };
    let mut pull_review = None;
    let message = apply_mutation(project, root, action, cancel, &mut pull_review);
    MutationResult {
        disk_changed: disk_maybe_changed && pull_review.is_none(),
        message,
        pull_review,
    }
}

fn apply_mutation(
    project: &Path,
    root: Option<&Path>,
    action: Mutation,
    cancel: &Cancellation,
    pull_review: &mut Option<PullReview>,
) -> Result<String> {
    if matches!(action, Mutation::Initialize) {
        if discover(project)?.is_some() {
            return Err("A Git repository already exists for this project.".into());
        }
        checked(git(project, ["init"])?)?;
        return Ok("Initialized Git repository.".into());
    }
    let current_root = discover(project)?;
    if current_root.as_deref() != root {
        return Err("The project Git repository changed. Refresh and retry.".into());
    }
    let action = match action {
        Mutation::MenuRefs(job) => return job.apply(project, root, cancel),
        Mutation::MenuChanges(job) => return job.apply(project, root, cancel),
        Mutation::MenuHistory(job) => return job.apply(project, root, cancel),
        Mutation::MenuOperation(job) => return job.apply(project, root, cancel),
        action => action,
    };
    let root = root.ok_or("This project has no Git repository.")?;
    match action {
        Mutation::Initialize
        | Mutation::MenuRefs(_)
        | Mutation::MenuChanges(_)
        | Mutation::MenuHistory(_)
        | Mutation::MenuOperation(_) => unreachable!(),
        Mutation::Stage(path) => {
            ensure_merged(root, &path)?;
            stage(root, &path)?;
            Ok("Staged changes.".into())
        }
        Mutation::StageSelected(paths) => update_index(root, Some(&paths), true, cancel),
        Mutation::StageAll => stage_all(root, cancel),
        Mutation::Unstage(path) => {
            ensure_merged(root, &path)?;
            let head = git(root, ["rev-parse", "--verify", "--quiet", "HEAD"])?;
            if head.status.success() {
                checked(git(
                    root,
                    [
                        OsStr::new("restore"),
                        OsStr::new("--staged"),
                        OsStr::new("--"),
                        path.as_os_str(),
                    ],
                )?)?;
            } else {
                checked(git(
                    root,
                    ["rm", "--cached", "--force", "--"]
                        .map(OsStr::new)
                        .into_iter()
                        .chain([path.as_os_str()]),
                )?)?;
            }
            Ok("Unstaged changes.".into())
        }
        Mutation::UnstageSelected(paths) => update_index(root, Some(&paths), false, cancel),
        Mutation::UnstageAll => update_index(root, None, false, cancel),
        Mutation::Commit(message) => commit(root, &message),
        Mutation::CommitGroup(job) => job.apply(root, cancel),
        Mutation::CommitAndPush { message, branch } => {
            if branch_name(root).as_deref() != Some(&branch) {
                return Err(
                    "The branch changed. Review the staged files before committing.".into(),
                );
            }
            commit(root, &message)
        }
        Mutation::Switch(branch) => {
            checked(git(root, ["switch", "--no-guess", "--", &branch])?)?;
            Ok(format!("Switched to {branch}."))
        }
        Mutation::Merge(branch) => {
            let refname = format!("refs/heads/{branch}");
            let output = git(root, ["merge", "--no-edit", "--", &refname])?;
            if !output.status.success() && has_unmerged(root)? {
                Ok(format!(
                    "Merge with {branch} has conflicts. Resolve each file to continue."
                ))
            } else {
                checked(output)?;
                Ok(format!("Merged {branch}."))
            }
        }
        Mutation::Resolve(path, side) => {
            let stages = require_unmerged(root, &path)?;
            if stages[side.stage()].is_some() {
                checked(git(
                    root,
                    ["checkout", side.checkout_option(), "--"]
                        .map(OsStr::new)
                        .into_iter()
                        .chain([path.as_os_str()]),
                )?)?;
                stage(root, &path)?;
            } else {
                checked(git(
                    root,
                    ["rm", "--force", "--"]
                        .map(OsStr::new)
                        .into_iter()
                        .chain([path.as_os_str()]),
                )?)?;
            }
            Ok("Staged conflict resolution.".into())
        }
        Mutation::StageResolution(path) => {
            require_unmerged(root, &path)?;
            let output = git(
                root,
                [
                    "-c",
                    "core.whitespace=-blank-at-eol,-blank-at-eof,-space-before-tab",
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--check",
                    "--",
                ]
                .map(OsStr::new)
                .into_iter()
                .chain([path.as_os_str()]),
            )?;
            if !output.status.success() {
                let report = display_text(&output.stdout);
                if report
                    .lines()
                    .any(|line| line.ends_with(": leftover conflict marker"))
                {
                    return Err(
                        "Save the file without conflict markers before staging the resolution."
                            .into(),
                    );
                }
                checked(output)?;
            }
            stage(root, &path)?;
            Ok("Staged conflict resolution.".into())
        }
        Mutation::Continue(operation) => {
            let repo = snapshot(root)?.ok_or("The repository is unavailable.")?;
            if repo.operation != Some(operation) {
                return Err("The Git operation changed. Refresh and retry.".into());
            }
            if has_unmerged(root)? {
                return Err("Resolve and stage all conflicts before continuing.".into());
            }
            let args = match operation {
                Operation::Merge => ["merge", "--continue"],
                Operation::Rebase => ["rebase", "--continue"],
                Operation::CherryPick => ["cherry-pick", "--continue"],
                Operation::Revert => ["revert", "--continue"],
            };
            continue_operation(
                root,
                &args,
                &format!("{} continued.", operation.label()),
                cancel,
            )
        }
        Mutation::Abort(operation) => {
            let repo = snapshot(root)?.ok_or("The repository is unavailable.")?;
            if repo.operation != Some(operation) {
                return Err("The Git operation changed. Refresh and retry.".into());
            }
            let args = match operation {
                Operation::Merge => ["merge", "--abort"],
                Operation::Rebase => ["rebase", "--abort"],
                Operation::CherryPick => ["cherry-pick", "--abort"],
                Operation::Revert => ["revert", "--abort"],
            };
            let mut git = command(root);
            git.args(args);
            workflows::execute(git, cancel)?;
            Ok(format!("{} aborted.", operation.label()))
        }
        Mutation::SkipRebase => {
            let repo = snapshot(root)?.ok_or("The repository is unavailable.")?;
            if repo.operation != Some(Operation::Rebase) {
                return Err("The rebase is no longer in progress.".into());
            }
            continue_operation(
                root,
                &["rebase", "--skip"],
                "Skipped the current commit.",
                cancel,
            )
        }
        Mutation::AmendRebase(message) => {
            let repo = snapshot(root)?.ok_or("The repository is unavailable.")?;
            if !repo.rebase_editing || has_unmerged(root)? {
                return Err("The rebase is not paused for editing a resolved commit.".into());
            }
            let mut git = command(root);
            git.args(["commit", "--amend"]);
            if message.trim().is_empty() {
                git.arg("--no-edit");
            } else {
                git.args(["--message", message.trim()]);
            }
            workflows::execute(git, cancel)?;
            Ok("Amended the paused commit. Continue the rebase when ready.".into())
        }
        Mutation::Patch(selection, hunk) => apply_hunk(root, &selection, &hunk),
        Mutation::RollbackBlock {
            selection,
            hunk,
            head,
        } => rollback_block(root, &selection, &hunk, &head, cancel),
        Mutation::ResolveText(resolution) => resolve_text(root, *resolution),
        Mutation::Network(network) => match network.apply(root, cancel)? {
            NetworkResult::Finished(message) => Ok(message),
            NetworkResult::Diverged(review) => {
                *pull_review = Some(review);
                Ok("The local and upstream branches have diverged.".into())
            }
        },
        Mutation::Stash(stash) => stash.apply(root, cancel),
        Mutation::Rebase(rebase) => rebase.apply(root, cancel),
        Mutation::Review(review) => review.apply(root, cancel),
    }
}

fn continue_operation(
    root: &Path,
    args: &[&str],
    success: &str,
    cancel: &Cancellation,
) -> Result<String> {
    let mut git = command(root);
    git.env("GIT_EDITOR", "true").args(args);
    match workflows::execute(git, cancel) {
        Err(_) if has_unmerged(root)? => {
            Ok("The next commit has conflicts. Resolve each file to continue.".into())
        }
        result => result.map(|_| success.to_owned()),
    }
}

fn resolve_text(root: &Path, resolution: Resolution) -> Result<String> {
    let Resolution {
        path,
        stages,
        original,
        result,
    } = resolution;
    if result.len() > MAX_SOURCE_BYTES || merge::has_markers(&result) {
        return Err(
            "Remove conflict markers and keep the result under 2 MiB before staging.".into(),
        );
    }
    let absolute = root.join(&path);
    let parent = absolute
        .parent()
        .ok_or("The resolution has no parent directory.")?;
    if require_unmerged(root, &path)? != stages || conflict_working_text(root, &path)? != original {
        return Err(
            "The file or Git conflict changed on disk. Reload the merge result before retrying."
                .into(),
        );
    }
    if original != result {
        let mut pending = run(tempfile::NamedTempFile::new_in(parent))?;
        run(pending.write_all(result.as_bytes()))?;
        run(pending
            .as_file()
            .set_permissions(run(fs::metadata(&absolute))?.permissions()))?;
        run(pending.as_file().sync_all())?;
        if require_unmerged(root, &path)? != stages
            || conflict_working_text(root, &path)? != original
        {
            return Err(
                "The file or Git conflict changed on disk. Reload the merge result before retrying."
                    .into(),
            );
        }
        pending
            .persist(&absolute)
            .map_err(|error| error.to_string())?;
    }
    stage(root, &path).map_err(|error| {
        format!("Saved the merged file, but Git could not stage it: {error}\nChoose Stage resolution to retry.")
    })?;
    Ok("Saved and staged the merged file.".into())
}

impl Operation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge",
            Self::Rebase => "Rebase",
            Self::CherryPick => "Cherry-pick",
            Self::Revert => "Revert",
        }
    }
}

fn stage(root: &Path, path: &Path) -> Result<()> {
    checked(git(
        root,
        ["add", "-A", "--"]
            .map(OsStr::new)
            .into_iter()
            .chain([path.as_os_str()]),
    )?)?;
    Ok(())
}

fn stage_all(root: &Path, cancel: &Cancellation) -> Result<String> {
    let repo = snapshot(root)?.ok_or("The Git repository is unavailable.")?;
    if repo.contains_kind(ChangeKind::Conflict) {
        return Err("Resolve conflicts before staging all files.".into());
    }
    if !repo.contains_kind(ChangeKind::Working) {
        return Ok("There are no unstaged files.".into());
    }
    let mut git = command(root);
    git.args(["add", "--all", "--"]);
    workflows::execute(git, cancel)?;
    Ok("Staged all files.".into())
}

fn update_index(
    root: &Path,
    paths: Option<&[PathBuf]>,
    staging: bool,
    cancel: &Cancellation,
) -> Result<String> {
    let repo = snapshot(root)?.ok_or("The Git repository is unavailable.")?;
    let kind = if staging {
        ChangeKind::Working
    } else {
        ChangeKind::Staged
    };
    let mut git = command(root);
    git.arg("--literal-pathspecs");
    if staging {
        git.args(["add", "--all"]);
    } else if repo.head.is_some() {
        git.args(["restore", "--staged"]);
    } else {
        git.args(["rm", "--cached", "--force", "-r"]);
    }

    let verb = if staging { "Staged" } else { "Unstaged" };
    let message = if let Some(paths) = paths {
        let changed: std::collections::HashSet<_> = repo
            .entries
            .iter()
            .filter(|entry| entry.includes(kind))
            .map(|entry| &entry.path)
            .collect();
        if paths.is_empty() || paths.iter().any(|path| !changed.contains(path)) {
            return Err(
                "The selected changes have changed. Refresh and select the files again.".into(),
            );
        }
        let mut pathspec = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
        for path in paths {
            pathspec
                .write_all(path.as_os_str().as_encoded_bytes())
                .and_then(|_| pathspec.write_all(&[0]))
                .map_err(|error| error.to_string())?;
        }
        git.arg("--pathspec-from-file")
            .arg(pathspec.path())
            .arg("--pathspec-file-nul");
        workflows::execute(git, cancel)?;
        format!("{verb} {} selected files.", paths.len())
    } else {
        if repo.operation.is_some() || repo.contains_kind(ChangeKind::Conflict) {
            return Err("Finish the Git operation before unstaging all files.".into());
        }
        if !repo.contains_kind(ChangeKind::Staged) {
            return Ok("There are no staged files.".into());
        }
        git.args(["--", "."]);
        workflows::execute(git, cancel)?;
        format!("{verb} all files.")
    };
    Ok(message)
}

fn ensure_merged(root: &Path, path: &Path) -> Result<()> {
    if unmerged_stages(root, path.as_os_str())?
        .iter()
        .all(Option::is_none)
    {
        Ok(())
    } else {
        Err("Use the conflict resolution actions for this file.".into())
    }
}

fn require_unmerged(root: &Path, path: &Path) -> Result<[Option<String>; 4]> {
    let stages = unmerged_stages(root, path.as_os_str())?;
    if stages.iter().all(Option::is_none) {
        Err("This file is no longer in conflict.".into())
    } else {
        Ok(stages)
    }
}

pub(super) fn has_unmerged(root: &Path) -> Result<bool> {
    checked(git(root, ["ls-files", "-u", "-z"])?).map(|result| !result.is_empty())
}

fn unmerged_stages(root: &Path, path: &OsStr) -> Result<[Option<String>; 4]> {
    let output = checked(git(
        root,
        ["ls-files", "-u", "-z", "--"]
            .map(OsStr::new)
            .into_iter()
            .chain([path]),
    )?)?;
    let mut stages = [None, None, None, None];
    for record in output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let header = record
            .split(|byte| *byte == b'\t')
            .next()
            .unwrap_or_default();
        let mut fields = header.split(|byte| *byte == b' ');
        let _mode = fields.next();
        let object = fields
            .next()
            .and_then(|field| std::str::from_utf8(field).ok());
        let index = fields
            .next()
            .and_then(|field| std::str::from_utf8(field).ok());
        if let (Some(object), Some(stage)) =
            (object, index.and_then(|stage| stage.parse::<usize>().ok()))
            && let Some(entry) = stages.get_mut(stage)
        {
            *entry = Some(object.to_owned());
        }
    }
    Ok(stages)
}

fn read_stage(root: &Path, object: &Option<String>) -> Result<Option<String>> {
    let Some(object) = object else {
        return Ok(None);
    };
    let bytes = capped_git(root, ["cat-file", "blob", object])?;
    if bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err_and(|error| error.error_len().is_some())
    {
        return Ok(Some("Binary file".into()));
    }
    Ok(Some(preview_string(bytes)))
}

pub fn head_text(project_root: &Path, path: &Path) -> Option<String> {
    let root = discover(project_root).ok()??;
    let relative = path.strip_prefix(&root).ok()?;
    if path
        .ancestors()
        .skip(1)
        .take_while(|directory| *directory != root)
        .any(|directory| directory.join(".git").exists())
    {
        return None;
    }
    let relative = if cfg!(windows) {
        OsString::from(relative.to_str()?.replace('\\', "/"))
    } else {
        relative.as_os_str().to_owned()
    };
    let mut object = OsString::from("HEAD:");
    object.push(&relative);
    let size = git(&root, [OsStr::new("cat-file"), OsStr::new("-s"), &object]).ok()?;
    if !size.status.success() {
        let mut path = OsString::from("./");
        path.push(relative);
        let ignored = command(&root)
            .args(["check-ignore", "--quiet", "--"])
            .arg(path)
            .output()
            .ok()?;
        return (ignored.status.code() == Some(1)).then(String::new);
    }
    let size = std::str::from_utf8(&size.stdout)
        .ok()?
        .trim()
        .parse::<usize>()
        .ok()?;
    if size > MAX_SOURCE_BYTES {
        return None;
    }
    let bytes =
        checked(git(&root, [OsStr::new("cat-file"), OsStr::new("blob"), &object]).ok()?).ok()?;
    if bytes.contains(&0) || bytes.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let text = std::str::from_utf8(bytes).ok()?;
    if text.contains("\r\n")
        && text
            .match_indices('\n')
            .all(|(index, _)| text.as_bytes().get(index.wrapping_sub(1)) == Some(&b'\r'))
    {
        Some(text.replace("\r\n", "\n"))
    } else {
        Some(text.to_owned())
    }
}

pub(super) fn command(root: &Path) -> Command {
    let mut command = Command::new("git");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    command
        .arg("--no-pager")
        .args(["-c", "core.fsmonitor=false"])
        .arg("-C")
        .arg(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    command
}

fn git(root: &Path, arguments: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Output> {
    run(command(root)
        .arg("--literal-pathspecs")
        .args(arguments)
        .output())
}

fn commit(root: &Path, message: &str) -> Result<String> {
    checked(git(root, ["commit", "--message", message.trim()])?)?;
    Ok("Created commit.".into())
}

pub(super) fn revision(root: &Path, name: &str) -> Option<String> {
    let output = checked(git(root, ["rev-parse", "--verify", "--quiet", name]).ok()?).ok()?;
    Some(display_text(git_line(&output)))
}

pub(super) fn branch_name(root: &Path) -> Option<String> {
    let output = checked(git(root, ["symbolic-ref", "--quiet", "HEAD"]).ok()?).ok()?;
    Some(display_text(
        git_line(&output).strip_prefix(b"refs/heads/")?,
    ))
}

fn capped_git(
    root: &Path,
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Vec<u8>> {
    let mut child = run(command(root)
        .arg("--literal-pathspecs")
        .args(arguments)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn())?;
    let mut stdout = child.stdout.take().expect("piped output");
    let mut stderr = child.stderr.take().expect("piped errors");
    let stderr = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr
            .by_ref()
            .take(MAX_PREVIEW_BYTES as u64)
            .read_to_end(&mut bytes);
        let _ = io::copy(&mut stderr, &mut io::sink());
        bytes
    });
    let mut bytes = Vec::new();
    let read = stdout
        .by_ref()
        .take((MAX_PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes);
    let truncated = bytes.len() > MAX_PREVIEW_BYTES;
    if truncated || read.is_err() {
        let _ = child.kill();
    }
    let status = run(child.wait());
    let errors = stderr.join().unwrap_or_default();
    run(read)?;
    let status = status?;
    if status.success() || truncated {
        Ok(bytes)
    } else {
        Err(failure(&Output {
            status,
            stdout: bytes,
            stderr: errors,
        }))
    }
}

fn run<T>(result: io::Result<T>) -> Result<T> {
    result.map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            "Git is unavailable. Install Git and make it available on your PATH.".into()
        } else {
            error.to_string()
        }
    })
}

fn checked(output: Output) -> Result<Vec<u8>> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failure(&output))
    }
}

pub(super) fn failure(output: &Output) -> String {
    let stderr = display_text(&output.stderr);
    let stdout = display_text(&output.stdout);
    let message = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    if message.trim().is_empty() {
        format!("Git exited with {}.", output.status)
    } else {
        message.trim().to_owned()
    }
}

fn preview_string(mut bytes: Vec<u8>) -> String {
    if bytes.len() <= MAX_PREVIEW_BYTES {
        return display_text(&bytes);
    }
    bytes.truncate(MAX_PREVIEW_BYTES);
    let mut text = display_text(&bytes);
    text.push_str("\n… Preview limited to 256 KiB.");
    text
}

#[cfg(unix)]
pub(super) fn path_from_git(bytes: &[u8]) -> Result<PathBuf> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
pub(super) fn path_from_git(bytes: &[u8]) -> Result<PathBuf> {
    std::str::from_utf8(bytes)
        .map(PathBuf::from)
        .map_err(|error| error.to_string())
}

pub(super) fn display_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn git_line(bytes: &[u8]) -> &[u8] {
    let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if cfg!(windows) {
        line.strip_suffix(b"\r").unwrap_or(line)
    } else {
        line
    }
}

pub(super) fn path_string(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(bytes.to_vec())
    }
    #[cfg(not(unix))]
    {
        OsString::from(display_text(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::workflows::{Data, Query, RebaseAction, query};

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            assert!(snapshot(&root).unwrap().is_none());
            mutate(&root, None, Mutation::Initialize, &Cancellation::default())
                .message
                .unwrap();
            for (key, value) in [
                ("user.name", "Sill Git Test"),
                ("user.email", "sill-test@example.com"),
                ("commit.gpgsign", "false"),
                ("core.autocrlf", "false"),
                ("core.hooksPath", ".git/no-hooks"),
            ] {
                checked(git(&root, ["config", "--local", key, value]).unwrap()).unwrap();
            }
            checked(git(&root, ["symbolic-ref", "HEAD", "refs/heads/main"]).unwrap()).unwrap();
            Self { _dir: dir, root }
        }

        fn action(&self, action: Mutation) -> MutationResult {
            mutate(
                &self.root,
                Some(&self.root),
                action,
                &Cancellation::default(),
            )
        }

        fn run(&self, action: Mutation) {
            self.action(action).message.unwrap();
        }

        fn repo(&self) -> Repository {
            snapshot(&self.root).unwrap().unwrap()
        }

        fn write(&self, path: &str, text: &str) {
            fs::write(self.root.join(path), text).unwrap();
        }

        fn diff(&self, path: &str, kind: ChangeKind) -> String {
            match preview(
                &self.repo(),
                &Selection {
                    path: path.into(),
                    kind,
                },
            ) {
                Preview::Diff(diff) => diff.patch.text().to_owned(),
                Preview::Unavailable(error) => panic!("{error}"),
                Preview::Conflict(_) => panic!("expected a diff"),
            }
        }
    }

    #[test]
    fn group_commits_recheck_files_and_keep_unrelated_staging() {
        let project = Fixture::new();
        for path in ["one", "two", "other"] {
            project.write(path, "first");
        }
        project.run(Mutation::StageAll);
        project.run(Mutation::Commit("Initial".into()));
        for path in ["one", "two", "other"] {
            project.write(path, "second");
        }
        project.run(Mutation::Stage("other".into()));
        let prepare = || {
            Mutation::CommitGroup(Box::new(
                super::super::groups::GroupCommit::prepare(
                    &project.root,
                    vec!["one".into(), "two".into()],
                    "Group".into(),
                    &Cancellation::default(),
                )
                .unwrap(),
            ))
        };
        let stale = prepare();
        project.write("two", "third");
        assert!(project.action(stale).message.is_err());
        project.run(prepare());
        let repo = project.repo();
        assert_eq!(repo.entries.len(), 1);
        assert!(repo.includes(&Selection {
            path: "other".into(),
            kind: ChangeKind::Staged
        }));
    }

    #[test]
    fn stages_literal_paths_and_distinguishes_index_from_worktree() {
        let project = Fixture::new();
        let path = "- spaced [x].txt";
        assert_eq!(project.repo().branch, "main");
        project.write(path, "first\n");
        assert_eq!(project.diff(path, ChangeKind::Working), "+first\n");
        assert_eq!(
            head_text(&project.root, &project.root.join(path)),
            Some(String::new())
        );
        project.run(Mutation::Stage(path.into()));
        assert!(project.repo().contains_kind(ChangeKind::Staged));
        project.run(Mutation::Unstage(path.into()));
        assert!(!project.repo().contains_kind(ChangeKind::Staged));

        project.run(Mutation::Stage(path.into()));
        project.run(Mutation::Commit("Initial commit".into()));
        project.write(path, "second\n");
        project.run(Mutation::Stage(path.into()));
        project.write(path, "third\n");
        assert!(project.diff(path, ChangeKind::Staged).contains("+second"));
        assert!(project.diff(path, ChangeKind::Working).contains("+third"));
        project.run(Mutation::Unstage(path.into()));
        assert_eq!(
            head_text(&project.root, &project.root.join(path)).as_deref(),
            Some("first\n")
        );

        project.write(".gitignore", "ignored\n");
        project.write("ignored", "ignored\n");
        assert!(head_text(&project.root, &project.root.join("ignored")).is_none());
        let nested = project.root.join("nested");
        fs::create_dir(&nested).unwrap();
        checked(git(&nested, ["init"]).unwrap()).unwrap();
        project.write("nested/file", "nested\n");
        assert!(head_text(&project.root, &nested.join("file")).is_none());
    }

    #[test]
    fn explicit_stage_all_updates_every_path_except_ignored_files() {
        let project = Fixture::new();
        project.write("tracked", "original\n");
        project.write(".gitignore", "ignored\n");
        project.run(Mutation::StageAll);
        project.run(Mutation::Commit("Initial commit".into()));

        fs::remove_file(project.root.join("tracked")).unwrap();
        project.write("file[1]", "new file\n");
        project.write("ignored", "ignored file\n");
        project.run(Mutation::Stage("file[1]".into()));
        let working = Selection {
            path: "tracked".into(),
            kind: ChangeKind::Working,
        };
        assert!(project.repo().includes(&working));

        project.run(Mutation::StageAll);
        assert!(!project.repo().contains_kind(ChangeKind::Working));
        assert!(project.repo().includes(&Selection {
            kind: ChangeKind::Staged,
            ..working
        }));
        assert!(
            !project
                .repo()
                .entries
                .iter()
                .any(|entry| entry.path == Path::new("ignored"))
        );
    }

    #[test]
    fn bulk_index_updates_preserve_literal_working_tree_paths() {
        let project = Fixture::new();
        project.write("file[1]", "first\n");
        project.write("file1", "other\n");
        project.write("second", "second\n");
        let selected = vec!["file[1]".into(), "second".into()];
        project.run(Mutation::StageSelected(selected.clone()));
        for path in &selected {
            assert!(project.repo().includes(&Selection {
                path: path.clone(),
                kind: ChangeKind::Staged
            }));
        }
        assert!(!project.repo().includes(&Selection {
            path: "file1".into(),
            kind: ChangeKind::Staged
        }));
        project.run(Mutation::UnstageAll);
        assert!(!project.repo().contains_kind(ChangeKind::Staged));
        project.run(Mutation::StageAll);
        project.run(Mutation::Commit("Initial commit".into()));

        fs::remove_file(project.root.join("file[1]")).unwrap();
        project.write("second", "staged edit\n");
        project.run(Mutation::StageSelected(selected));
        project.write("second", "working edit\n");
        project.run(Mutation::UnstageSelected(vec!["second".into()]));
        assert!(project.repo().contains_kind(ChangeKind::Staged));
        project.run(Mutation::UnstageAll);
        assert!(!project.repo().contains_kind(ChangeKind::Staged));
        assert!(!project.root.join("file[1]").exists());
        assert_eq!(
            fs::read_to_string(project.root.join("second")).unwrap(),
            "working edit\n"
        );
    }

    #[test]
    fn rolls_back_one_block_and_saves_a_recovery_patch() {
        let project = Fixture::new();
        let original: String = (0..20).map(|line| format!("line {line}\n")).collect();
        project.write("tracked", &original);
        project.run(Mutation::Stage("tracked".into()));
        project.run(Mutation::Commit("Initial commit".into()));
        let head = project.repo().head.unwrap();
        let updated = original
            .replace("line 0\n", "first\n")
            .replace("line 19\n", "last\n");
        project.write("tracked", &updated);

        let working = Selection {
            path: "tracked".into(),
            kind: ChangeKind::Working,
        };
        let Preview::Diff(diff) = preview(&project.repo(), &working) else {
            panic!("expected working diff");
        };
        let rollback = |selection, hunk| Mutation::RollbackBlock {
            selection,
            hunk,
            head: head.clone(),
        };
        project.write("tracked", &updated.replace("line 10\n", "external edit\n"));
        assert!(
            project
                .action(rollback(working.clone(), diff.hunks[0].clone()))
                .message
                .unwrap_err()
                .contains("changed")
        );
        project.write("tracked", &updated);

        let result = project.action(rollback(working, diff.hunks[0].clone()));
        assert!(result.disk_changed);
        let message = result.message.unwrap();
        let backup = message.split_once("Backup patch: ").unwrap().1;
        let remaining = original.replace("line 19\n", "last\n");
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            remaining
        );
        assert!(fs::read_to_string(backup).unwrap().contains("+first"));
        assert!(!fs::read_to_string(backup).unwrap().contains("+last"));
        checked(git(&project.root, ["apply", "--", backup]).unwrap()).unwrap();
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            updated
        );

        project.run(Mutation::Stage("tracked".into()));
        let staged = Selection {
            path: "tracked".into(),
            kind: ChangeKind::Staged,
        };
        let Preview::Diff(diff) = preview(&project.repo(), &staged) else {
            panic!("expected staged diff");
        };
        project.write("tracked", &updated.replace("first\n", "unstaged edit\n"));
        let error = project
            .action(rollback(staged.clone(), diff.hunks[0].clone()))
            .message
            .unwrap_err();
        assert!(error.contains("staged version must match"));
        assert!(
            project
                .diff("tracked", ChangeKind::Staged)
                .contains("+first")
        );
        assert!(
            project
                .diff("tracked", ChangeKind::Working)
                .contains("+unstaged edit")
        );
        project.write("tracked", &updated);
        project.run(rollback(staged, diff.hunks[0].clone()));
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            remaining
        );
        assert_eq!(
            display_text(&checked(git(&project.root, ["show", ":tracked"]).unwrap()).unwrap()),
            remaining
        );
        assert!(project.diff("tracked", ChangeKind::Working).is_empty());
    }

    #[test]
    fn stages_and_reverses_one_hunk_and_rejects_a_stale_preview() {
        let project = Fixture::new();
        let original: String = (0..20).map(|line| format!("line {line}\n")).collect();
        project.write("tracked", &original);
        project.run(Mutation::Stage("tracked".into()));
        project.run(Mutation::Commit("Initial commit".into()));

        let task = Selection {
            path: "tracked".into(),
            kind: ChangeKind::Working,
        };
        let staged = Selection {
            path: "tracked".into(),
            kind: ChangeKind::Staged,
        };
        let updated = original
            .replace("line 0\n", "first\n")
            .replace("line 19\n", "last\n");
        project.write("tracked", &updated);
        let Preview::Diff(diff) = preview(&project.repo(), &task) else {
            panic!("expected working diff");
        };
        assert_eq!(diff.hunks.len(), 2);
        project.run(Mutation::Patch(task.clone(), diff.hunks[0].clone()));
        assert!(
            project
                .diff("tracked", ChangeKind::Staged)
                .contains("+first")
        );
        assert!(
            !project
                .diff("tracked", ChangeKind::Staged)
                .contains("+last")
        );
        assert!(
            project
                .diff("tracked", ChangeKind::Working)
                .contains("+last")
        );
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            updated
        );

        let stale = project.action(Mutation::Patch(task, diff.hunks[1].clone()));
        assert!(stale.message.unwrap_err().contains("changed"));
        let Preview::Diff(diff) = preview(&project.repo(), &staged) else {
            panic!("expected staged diff");
        };
        project.run(Mutation::Patch(staged, diff.hunks[0].clone()));
        assert!(!project.repo().contains_kind(ChangeKind::Staged));
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            updated
        );
    }

    #[test]
    fn fetches_pulls_and_pushes_using_a_local_remote() {
        let project = Fixture::new();
        project.write("tracked", "first\n");
        project.run(Mutation::Stage("tracked".into()));
        project.run(Mutation::Commit("First commit".into()));

        let remote_dir = tempfile::tempdir().unwrap();
        let remote = remote_dir.path().join("remote.git");
        fs::create_dir(&remote).unwrap();
        checked(git(&remote, ["init", "--bare"]).unwrap()).unwrap();
        checked(
            git(
                &project.root,
                [
                    OsStr::new("remote"),
                    OsStr::new("add"),
                    OsStr::new("origin"),
                    remote.as_os_str(),
                ],
            )
            .unwrap(),
        )
        .unwrap();
        project.run(Mutation::Network(Network::Push {
            remote: "origin".into(),
            branch: "main".into(),
            target: "refs/heads/main".into(),
            set_upstream: true,
        }));
        assert_eq!(revision(&remote, "refs/heads/main"), project.repo().head);
        assert_eq!(project.repo().upstream.as_deref(), Some("origin"));
        assert_eq!(
            project.repo().push_target.as_deref(),
            Some("refs/heads/main")
        );

        let clone = remote_dir.path().join("clone");
        checked(
            git(
                &project.root,
                [
                    OsStr::new("clone"),
                    OsStr::new("-b"),
                    OsStr::new("main"),
                    remote.as_os_str(),
                    clone.as_os_str(),
                ],
            )
            .unwrap(),
        )
        .unwrap();
        fs::write(clone.join("tracked"), "updated\n").unwrap();
        checked(git(&clone, ["add", "tracked"]).unwrap()).unwrap();
        checked(
            git(
                &clone,
                [
                    "-c",
                    "user.name=Remote",
                    "-c",
                    "user.email=remote@example.com",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-m",
                    "Remote update",
                ],
            )
            .unwrap(),
        )
        .unwrap();
        checked(git(&clone, ["push", "origin", "main"]).unwrap()).unwrap();

        project.run(Mutation::Network(Network::Fetch("origin".into())));
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            "first\n"
        );
        project.run(Mutation::Network(Network::Pull {
            remote: "origin".into(),
            branch: "main".into(),
            target: "refs/heads/main".into(),
        }));
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            "updated\n"
        );
    }

    #[test]
    fn scopes_history_and_previews_a_literal_renamed_path() {
        let project = Fixture::new();
        project.write("original.txt", "original file\n");
        project.run(Mutation::Stage("original.txt".into()));
        project.run(Mutation::Commit("Starting point".into()));
        let base = project.repo().head.unwrap();
        checked(git(&project.root, ["switch", "-c", "topic"]).unwrap()).unwrap();
        checked(
            git(
                &project.root,
                ["mv", "--", "original.txt", "renamed[1].txt"],
            )
            .unwrap(),
        )
        .unwrap();
        project.write("other.txt", "other change\n");
        project.run(Mutation::Stage("other.txt".into()));
        project.run(Mutation::Commit("Rename original".into()));
        let tip = project.repo().head.unwrap();
        checked(git(&project.root, ["switch", "main"]).unwrap()).unwrap();
        checked(
            git(
                &project.root,
                ["update-ref", "refs/remotes/origin/topic", &tip],
            )
            .unwrap(),
        )
        .unwrap();
        project.write("main.txt", "main branch\n");
        project.run(Mutation::Stage("main.txt".into()));
        project.run(Mutation::Commit("Only on main".into()));

        let cancel = Cancellation::default();
        let all = super::super::log::load(&project.root, &Default::default(), &cancel).unwrap();
        assert!(all.rows.iter().any(|row| row.matches("only on main")));
        let branch = all
            .branches
            .into_iter()
            .find(|branch| branch.remote && branch.label == "origin/topic")
            .unwrap();
        let scope = super::super::log::Scope {
            branch: Some(branch),
            ..Default::default()
        };
        let filtered = super::super::log::load(&project.root, &scope, &cancel).unwrap();
        assert_eq!(
            filtered
                .rows
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            [tip.as_str(), base.as_str()]
        );

        let Data::CommitDetails(details) =
            query(&project.root, &Query::CommitDetails(tip.clone()), &cancel).unwrap()
        else {
            panic!("expected commit details");
        };
        assert_eq!(details.message, "Rename original");
        assert_eq!(details.files.len(), 2);
        let renamed = details
            .files
            .iter()
            .find(|file| file.status == 'R')
            .unwrap();
        assert_eq!(renamed.previous.as_deref(), Some(Path::new("original.txt")));
        assert_eq!(renamed.path, Path::new("renamed[1].txt"));
        let Data::Patch(patch) = query(
            &project.root,
            &Query::CommitPatch {
                id: tip,
                paths: renamed.paths(),
            },
            &cancel,
        )
        .unwrap() else {
            panic!("expected renamed file patch");
        };
        assert!(patch.text().contains("rename to renamed[1].txt"));
        assert!(!patch.text().contains("other.txt"));
    }

    #[test]
    fn reviews_log_and_blame_stashes_changes_and_rebases_a_linear_range() {
        let project = Fixture::new();
        project.write("tracked", "first\n");
        project.run(Mutation::Stage("tracked".into()));
        project.run(Mutation::Commit("First commit".into()));
        let base = project.repo().head.unwrap();
        project.write("second", "second\n");
        project.run(Mutation::Stage("second".into()));
        project.run(Mutation::Commit("Second commit".into()));
        project.write("third", "third\n");
        project.run(Mutation::Stage("third".into()));
        project.run(Mutation::Commit("Third commit".into()));

        let cancel = Cancellation::default();
        let Data::Log(rows) =
            query(&project.root, &Query::Log(Default::default()), &cancel).unwrap()
        else {
            panic!("expected graph");
        };
        assert_eq!(rows.rows.len(), 3);
        assert!(rows.rows.iter().any(|row| row.subject == "Second commit"));
        let Data::Text(blame) = query(
            &project.root,
            &Query::Blame(project.root.join("tracked")),
            &cancel,
        )
        .unwrap() else {
            panic!("expected blame");
        };
        let annotation =
            crate::git::line_blame::lookup(&project.root, Path::new("tracked"), 0, &cancel)
                .unwrap();
        assert!(annotation.contains("Sill Git Test") && annotation.contains("First commit"));
        assert!(blame.contains("Sill Git Test"));
        assert!(blame.contains("first"));

        project.write("tracked", "changed\n");
        project.run(Mutation::Stash(Stash::Save {
            message: "in progress".into(),
            include_untracked: false,
        }));
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            "first\n"
        );
        let Data::Stashes(stashes) = query(&project.root, &Query::Stashes, &cancel).unwrap() else {
            panic!("expected stashes");
        };
        assert_eq!(stashes.len(), 1);
        assert!(stashes[0].summary.contains("in progress"));
        let Data::Patch(patch) =
            query(&project.root, &Query::Stash(stashes[0].id.clone()), &cancel).unwrap()
        else {
            panic!("expected stash patch");
        };
        assert!(patch.text().contains("+changed"));

        let Data::Rebase(mut plan) = query(&project.root, &Query::Rebase(base), &cancel).unwrap()
        else {
            panic!("expected plan");
        };
        assert_eq!(plan.commits.len(), 2);
        plan.commits[0].action = RebaseAction::Edit;
        plan.commits[1].action = RebaseAction::Drop;
        project.run(Mutation::Rebase(plan));
        assert!(project.repo().rebase_editing);
        project.run(Mutation::AmendRebase("Edited second commit".into()));
        project.run(Mutation::Continue(Operation::Rebase));
        let head_subject =
            checked(git(&project.root, ["log", "-1", "--format=%s"]).unwrap()).unwrap();
        assert_eq!(display_text(&head_subject).trim(), "Edited second commit");
        assert!(!project.root.join("third").exists());
        assert!(project.root.join("second").is_file());

        project.run(Mutation::Stash(Stash::Apply {
            id: stashes[0].id.clone(),
            restore_index: true,
        }));
        assert_eq!(
            fs::read_to_string(project.root.join("tracked")).unwrap(),
            "changed\n"
        );
        let Data::Stashes(stashes) = query(&project.root, &Query::Stashes, &cancel).unwrap() else {
            panic!("expected stashes");
        };
        assert_eq!(stashes.len(), 1);
        project.run(Mutation::Stash(Stash::Save {
            message: "next".into(),
            include_untracked: false,
        }));
        let stale = project.action(Mutation::Stash(Stash::Drop {
            selector: stashes[0].selector.clone(),
            id: stashes[0].id.clone(),
        }));
        assert!(stale.message.unwrap_err().contains("stash list changed"));
        project.run(Mutation::Stash(Stash::Drop {
            selector: "stash@{1}".into(),
            id: stashes[0].id.clone(),
        }));
        let Data::Stashes(stashes) = query(&project.root, &Query::Stashes, &cancel).unwrap() else {
            panic!("expected stashes");
        };
        assert_eq!(stashes.len(), 1);
        assert!(stashes[0].summary.contains("next"));
    }

    #[test]
    fn shelves_only_literal_selected_paths() {
        let project = Fixture::new();
        for path in ["one[1]", "one1"] {
            project.write(path, "base\n");
            project.run(Mutation::Stage(path.into()));
        }
        project.run(Mutation::Commit("Initial commit".into()));
        project.write("one[1]", "shelve\n");
        project.write("one1", "keep\n");
        project.run(Mutation::Stash(Stash::SavePaths {
            message: "Selected changes".into(),
            paths: vec![PathBuf::from("one[1]")],
        }));
        assert_eq!(
            fs::read_to_string(project.root.join("one[1]")).unwrap(),
            "base\n"
        );
        assert_eq!(
            fs::read_to_string(project.root.join("one1")).unwrap(),
            "keep\n"
        );
    }

    #[test]
    fn resolves_merge_manually_by_side_and_by_deletion() {
        let project = Fixture::new();
        for path in ["manual", "side", "deleted", "draft"] {
            project.write(path, "base\n");
            project.run(Mutation::Stage(path.into()));
        }
        project.run(Mutation::Commit("Initial commit".into()));

        assert!(
            git(&project.root, ["branch", "feature"])
                .unwrap()
                .status
                .success()
        );
        assert!(
            project
                .action(Mutation::Switch("feature".into()))
                .disk_changed
        );
        for path in ["manual", "side", "draft"] {
            project.write(path, "incoming\n");
            project.run(Mutation::Stage(path.into()));
        }
        fs::remove_file(project.root.join("deleted")).unwrap();
        project.run(Mutation::Stage("deleted".into()));
        project.run(Mutation::Commit("Feature".into()));

        project.run(Mutation::Switch("main".into()));
        for path in ["manual", "side", "deleted", "draft"] {
            project.write(path, "current\n");
            project.run(Mutation::Stage(path.into()));
        }
        project.run(Mutation::Commit("Main changes".into()));

        let merge = project.action(Mutation::Merge("feature".into()));
        assert!(merge.disk_changed);
        assert!(merge.message.unwrap().contains("has conflicts"));
        let repo = project.repo();
        assert_eq!(repo.operation, Some(Operation::Merge));
        assert!(repo.contains_kind(ChangeKind::Conflict));
        let Preview::Conflict(conflict) = preview(
            &repo,
            &Selection {
                path: "side".into(),
                kind: ChangeKind::Conflict,
            },
        ) else {
            panic!("expected conflict inputs");
        };
        assert_eq!(conflict.base.as_deref(), Some("base\n"));
        assert_eq!(conflict.current.as_deref(), Some("current\n"));
        assert_eq!(conflict.incoming.as_deref(), Some("incoming\n"));

        let rejected = project.action(Mutation::StageResolution("manual".into()));
        assert!(rejected.message.unwrap_err().contains("conflict markers"));
        project.write("manual", "combined \n");
        project.run(Mutation::StageResolution("manual".into()));
        let draft_path = Selection {
            path: "draft".into(),
            kind: ChangeKind::Conflict,
        };
        let Preview::Conflict(draft) = preview(&repo, &draft_path) else {
            panic!("expected editable conflict");
        };
        let original = draft.working.unwrap();
        project.write("draft", "external edit\n");
        let rejected = project.action(Mutation::ResolveText(Box::new(Resolution {
            path: "draft".into(),
            stages: draft.stages.clone(),
            original,
            result: "drafted\n".into(),
        })));
        assert!(rejected.message.unwrap_err().contains("changed on disk"));
        assert_eq!(
            fs::read_to_string(project.root.join("draft")).unwrap(),
            "external edit\n"
        );
        project.run(Mutation::ResolveText(Box::new(Resolution {
            path: "draft".into(),
            stages: draft.stages,
            original: "external edit\n".into(),
            result: "drafted\n".into(),
        })));
        assert_eq!(
            fs::read_to_string(project.root.join("draft")).unwrap(),
            "drafted\n"
        );
        project.run(Mutation::Resolve("side".into(), Side::Incoming));
        project.run(Mutation::Resolve("deleted".into(), Side::Incoming));
        assert!(!project.root.join("deleted").exists());
        assert_eq!(
            fs::read_to_string(project.root.join("side")).unwrap(),
            "incoming\n"
        );

        project.run(Mutation::Continue(Operation::Merge));
        let repo = project.repo();
        assert_eq!(repo.operation, None);
        assert!(repo.entries.is_empty());
    }
}
