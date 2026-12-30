use super::diff_view::Patch;
use super::repository::{self, Result, command, display_text, revision};
use serde::Deserialize;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(90);
const MAX_REBASE_COMMITS: usize = 100;

#[derive(Clone, Debug, Default)]
pub(super) struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub(super) fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug)]
pub(super) enum Network {
    Fetch(String),
    Pull {
        remote: String,
        branch: String,
        target: String,
    },
    IntegratePull(PullReview, PullStrategy),
    Push {
        remote: String,
        branch: String,
        target: String,
        set_upstream: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub(super) enum PullStrategy {
    Merge,
    Rebase,
}

#[derive(Clone, Debug)]
pub(super) struct PullReview {
    pub root: PathBuf,
    pub branch: String,
    pub remote: String,
    pub target: String,
    pub local_count: usize,
    pub incoming_count: usize,
    local: String,
    incoming: String,
}

pub(super) enum NetworkResult {
    Finished(String),
    Diverged(PullReview),
}

impl Network {
    pub fn apply(self, root: &Path, cancel: &Cancellation) -> Result<NetworkResult> {
        let mut git = command(root);
        let message = match self {
            Self::Fetch(remote) => {
                git.args(["fetch", "--", &remote]);
                format!("Fetched {remote}.")
            }
            Self::Pull {
                remote,
                branch,
                target,
            } => return PullReview::fetch(root, remote, branch, target, cancel),
            Self::IntegratePull(review, strategy) => {
                return review.integrate(root, Some(strategy), cancel);
            }
            Self::Push {
                remote,
                branch,
                target,
                set_upstream,
            } => {
                check_branch(root, &branch)?;
                let refspec = format!("refs/heads/{branch}:{target}");
                git.args(["push", "--porcelain"])
                    .args(set_upstream.then_some("--set-upstream"))
                    .args(["--", &remote, &refspec]);
                format!("Pushed {branch} to {remote}.")
            }
        };
        execute(git, cancel)?;
        Ok(NetworkResult::Finished(message))
    }
}

impl PullReview {
    fn fetch(
        root: &Path,
        remote: String,
        branch: String,
        target: String,
        cancel: &Cancellation,
    ) -> Result<NetworkResult> {
        let local = pull_source(root, &branch, &remote, &target)?;
        // A private ref keeps concurrent fetches from replacing the reviewed commit.
        let temporary = tempfile::Builder::new()
            .prefix("sill-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        let reference = format!(
            "refs/sill/pull/{}",
            temporary
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        );
        let refspec = format!("{target}:{reference}");
        let mut git = command(root);
        git.args(["fetch", "--atomic", "--", &remote, &refspec]);
        let fetched = execute(git, cancel);
        let incoming = revision(root, &reference);
        if incoming.is_some() {
            repository::delete_temporary_ref(root, &reference)?;
        }
        fetched?;
        let incoming = incoming.ok_or("Git did not return the fetched commit. Retry Pull.")?;
        let mut git = command(root);
        git.args([
            "rev-list",
            "--left-right",
            "--count",
            &format!("{local}...{incoming}"),
            "--",
        ]);
        let bytes = execute(git, cancel)?;
        let counts = display_text(&bytes);
        let (local_count, incoming_count) = counts
            .trim()
            .split_once('\t')
            .and_then(|(left, right)| Some((left.parse().ok()?, right.parse().ok()?)))
            .ok_or("Git did not return the branch comparison. Retry Pull.")?;
        let review = Self {
            root: root.into(),
            branch,
            remote,
            target,
            local_count,
            incoming_count,
            local,
            incoming,
        };
        review.validate(root)?;
        match (local_count, incoming_count) {
            (_, 0) => Ok(NetworkResult::Finished(format!(
                "{} is up to date.",
                review.branch
            ))),
            (0, _) => review.integrate(root, None, cancel),
            _ => Ok(NetworkResult::Diverged(review)),
        }
    }

    fn validate(&self, root: &Path) -> Result<()> {
        if root != self.root
            || pull_source(root, &self.branch, &self.remote, &self.target)? != self.local
        {
            return Err("The branch changed. Run Pull again to review the latest commits.".into());
        }
        Ok(())
    }

    fn integrate(
        self,
        root: &Path,
        strategy: Option<PullStrategy>,
        cancel: &Cancellation,
    ) -> Result<NetworkResult> {
        self.validate(root)?;
        let mut git = command(root);
        let operation = match strategy {
            Some(PullStrategy::Rebase) => {
                super::menu_refs::protect_untracked_files(root, &self.incoming, "Rebase", cancel)?;
                git.args([
                    "-c",
                    "rebase.updateRefs=false",
                    "rebase",
                    "--no-fork-point",
                    "--no-autostash",
                ]);
                "Rebase"
            }
            Some(PullStrategy::Merge) => {
                git.args([
                    "merge",
                    "--ff",
                    "--no-edit",
                    "--no-autostash",
                    "--no-overwrite-ignore",
                ]);
                "Merge"
            }
            None => {
                git.args([
                    "merge",
                    "--ff-only",
                    "--no-edit",
                    "--no-autostash",
                    "--no-overwrite-ignore",
                ]);
                "Update"
            }
        };
        git.env("GIT_EDITOR", "true").args(["--", &self.incoming]);
        match execute(git, cancel) {
            Err(_) if repository::has_unmerged(root)? => Ok(NetworkResult::Finished(format!(
                "{operation} stopped with conflicts. Resolve the files in Commit to continue."
            ))),
            result => result.map(|_| {
                NetworkResult::Finished(format!(
                    "Updated {} from {}.",
                    self.branch,
                    self.upstream()
                ))
            }),
        }
    }

    pub fn upstream(&self) -> String {
        format!(
            "{}/{}",
            self.remote,
            self.target.trim_start_matches("refs/heads/")
        )
    }
}

fn pull_source(root: &Path, branch: &str, remote: &str, target: &str) -> Result<String> {
    check_branch(root, branch)?;
    if repository::current_operation(root)?.is_some() {
        return Err("Finish the Git operation in progress before pulling.".into());
    }
    if repository::configured_branch_field(root, branch, "remote").as_deref() != Some(remote)
        || repository::configured_branch_field(root, branch, "merge").as_deref() != Some(target)
    {
        return Err("The upstream changed. Run Pull again from the current branch.".into());
    }
    revision(root, "HEAD").ok_or_else(|| "The current branch has no commits to update.".into())
}

fn check_branch(root: &Path, branch: &str) -> Result<()> {
    if repository::branch_name(root).as_deref() == Some(branch) {
        Ok(())
    } else {
        Err("The branch changed. Retry from the updated Git toolbar.".into())
    }
}

#[derive(Debug)]
pub(super) enum Stash {
    Save {
        message: String,
        include_untracked: bool,
    },
    SavePaths {
        message: String,
        paths: Vec<PathBuf>,
    },
    SaveStaged {
        message: String,
    },
    Apply {
        id: String,
        restore_index: bool,
    },
    Drop {
        selector: String,
        id: String,
    },
}

impl Stash {
    pub fn apply(self, root: &Path, cancel: &Cancellation) -> Result<String> {
        let mut git = command(root);
        match self {
            Self::Save {
                message,
                include_untracked,
            } => {
                git.args(["stash", "push"])
                    .args(include_untracked.then_some("--include-untracked"));
                if !message.trim().is_empty() {
                    git.args(["--message", message.trim()]);
                }
                let output = execute(git, cancel)?;
                Ok(display_text(&output).trim().to_owned())
            }
            Self::SavePaths { message, paths } => {
                if paths.is_empty()
                    || paths.iter().any(|path| {
                        !path
                            .components()
                            .all(|component| matches!(component, std::path::Component::Normal(_)))
                    })
                {
                    return Err("Choose valid files to shelve.".into());
                }
                git.args([
                    "--literal-pathspecs",
                    "stash",
                    "push",
                    "--include-untracked",
                    "--message",
                    &message,
                    "--",
                ])
                .args(paths);
                let output = execute(git, cancel)?;
                Ok(display_text(&output).trim().to_owned())
            }
            Self::SaveStaged { message } => {
                git.args(["stash", "push", "--staged", "--message", &message]);
                let output = execute(git, cancel)?;
                Ok(display_text(&output).trim().to_owned())
            }
            Self::Apply { id, restore_index } => {
                git.args(["stash", "apply"])
                    .args(restore_index.then_some("--index"))
                    .arg(id);
                execute(git, cancel).map_err(|error| {
                    format!(
                        "{error}\nThe stash remains in the list. Review any conflicts in Commit."
                    )
                })?;
                Ok("Applied stash. The entry is still saved.".into())
            }
            Self::Drop { selector, id } => {
                if revision(root, &selector).as_deref() != Some(&id) {
                    return Err(
                        "The stash list changed. Refresh and select the entry again.".into(),
                    );
                }
                git.args(["stash", "drop", &selector]);
                execute(git, cancel)?;
                Ok(format!("Dropped {selector}."))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Query {
    Log(super::log::Scope),
    Commit(String),
    CommitDetails(String),
    CommitPatch { id: String, paths: Vec<PathBuf> },
    Blame(PathBuf),
    Stashes,
    Stash(String),
    Rebase(String),
    PullRequests,
    PullRequest(String),
}

pub(super) enum Data {
    Log(super::log::Log),
    CommitDetails(super::log::details::Details),
    Text(String),
    Patch(Patch),
    Stashes(Vec<StashEntry>),
    Rebase(Rebase),
    PullRequests(Vec<PullRequest>),
    PullRequest(PullRequestDetail, Patch),
}

pub(super) fn query(root: &Path, query: &Query, cancel: &Cancellation) -> Result<Data> {
    let mut git = command(root);
    let text = |git: Command| execute(git, cancel).map(|bytes| display_text(&bytes));
    match query {
        Query::Log(scope) => super::log::load(root, scope, cancel).map(Data::Log),
        Query::CommitDetails(id) => {
            super::log::details::load(root, id, cancel).map(Data::CommitDetails)
        }
        Query::Commit(id) | Query::CommitPatch { id, .. } => {
            git.args(["--literal-pathspecs"]).args([
                "show",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-show-signature",
                "--diff-merges=first-parent",
                "--find-renames",
                "--patch",
            ]);
            match query {
                Query::CommitPatch { paths, .. } => {
                    git.args(["--format=", id, "--"]).args(paths);
                }
                _ => {
                    git.args(["--stat", id, "--"]);
                }
            }
            Ok(Data::Patch(Patch::new(text(git)?)))
        }
        Query::Blame(path) => {
            let path = path
                .strip_prefix(root)
                .map_err(|_| "The file is outside this repository.")?;
            git.args(["--literal-pathspecs", "blame", "--date=short", "--"])
                .arg(path);
            Ok(Data::Text(text(git)?))
        }
        Query::Stashes => {
            git.args([
                "stash",
                "list",
                "--max-count=100",
                "--format=%gd%x1f%H%x1f%gs",
            ]);
            let entries = text(git)?.lines().filter_map(stash_entry).collect();
            Ok(Data::Stashes(entries))
        }
        Query::Stash(id) => {
            git.args([
                "stash",
                "show",
                "--include-untracked",
                "--patch",
                "--no-color",
                id,
            ]);
            Ok(Data::Patch(Patch::new(text(git)?)))
        }
        Query::Rebase(base) => Rebase::prepare(root, base, cancel).map(Data::Rebase),
        Query::PullRequests => {
            let mut gh = github(root);
            gh.args([
                "pr",
                "list",
                "--limit",
                "40",
                "--json",
                "number,title,url,author,isDraft",
            ]);
            let bytes = execute(gh, cancel)?;
            let pulls = serde_json::from_slice::<Vec<PullRequest>>(&bytes)
                .map_err(|error| format!("Couldn’t read pull requests: {error}"))?;
            Ok(Data::PullRequests(
                pulls.into_iter().filter(PullRequest::valid_url).collect(),
            ))
        }
        Query::PullRequest(url) => {
            let mut gh = github(root);
            gh.args([
                "pr",
                "view",
                url,
                "--json",
                "body,headRefName,baseRefName,comments,reviews,headRefOid,statusCheckRollup",
            ]);
            let info = serde_json::from_slice::<PullRequestDetail>(&execute(gh, cancel)?)
                .map_err(|error| format!("Couldn’t read pull request details: {error}"))?;
            let mut gh = github(root);
            gh.args(["pr", "diff", url, "--color=never"]);
            Ok(Data::PullRequest(info, Patch::new(text(gh)?)))
        }
    }
}

pub(super) struct StashEntry {
    pub selector: String,
    pub id: String,
    pub summary: String,
}

fn stash_entry(line: &str) -> Option<StashEntry> {
    let mut fields = line.splitn(3, '\u{1f}');
    Some(StashEntry {
        selector: fields.next()?.into(),
        id: fields.next()?.into(),
        summary: fields.next()?.into(),
    })
}

#[derive(Clone, Debug)]
pub(super) struct Rebase {
    branch: String,
    head: String,
    pub base: String,
    pub commits: Vec<RebaseCommit>,
}

#[derive(Clone, Debug)]
pub(super) struct RebaseCommit {
    id: String,
    pub subject: String,
    pub action: RebaseAction,
}

impl RebaseCommit {
    pub fn short_id(&self) -> &str {
        &self.id[..self.id.len().min(9)]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RebaseAction {
    #[default]
    Pick,
    Edit,
    Squash,
    Fixup,
    Drop,
}

impl RebaseAction {
    pub const ALL: [Self; 5] = [
        Self::Pick,
        Self::Edit,
        Self::Squash,
        Self::Fixup,
        Self::Drop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Edit => "edit",
            Self::Squash => "squash",
            Self::Fixup => "fixup",
            Self::Drop => "drop",
        }
    }
}

impl Rebase {
    fn prepare(root: &Path, base: &str, cancel: &Cancellation) -> Result<Self> {
        let branch = repository::branch_name(root).ok_or("Switch to a branch before rebasing.")?;
        let head = revision(root, "HEAD").ok_or("There are no commits to rebase.")?;
        let mut git = command(root);
        git.args(["merge-base", "--is-ancestor", base, &head]);
        execute(git, cancel)
            .map_err(|error| format!("Select an ancestor of the current branch. {error}"))?;
        let range = format!("{base}..{head}");
        let mut git = command(root);
        git.args(["log", "--reverse", "--format=%H%x1f%P%x1f%s"])
            .arg(format!("--max-count={}", MAX_REBASE_COMMITS + 1))
            .args([&range, "--"]);
        let bytes = execute(git, cancel)?;
        let mut commits = vec![];
        for line in display_text(&bytes).lines() {
            let mut fields = line.splitn(3, '\u{1f}');
            let id = fields.next().unwrap_or_default();
            let parents = fields.next().unwrap_or_default();
            if parents.split_ascii_whitespace().count() > 1 {
                return Err(
                    "Choose a linear range of commits. This range contains a merge commit.".into(),
                );
            }
            commits.push(RebaseCommit {
                id: id.into(),
                subject: fields.next().unwrap_or_default().into(),
                action: RebaseAction::Pick,
            });
        }
        if commits.is_empty() || commits.len() > MAX_REBASE_COMMITS {
            return Err(format!(
                "Select a range of 1–{MAX_REBASE_COMMITS} commits to rebase."
            ));
        }
        Ok(Self {
            branch,
            head,
            base: base.into(),
            commits,
        })
    }

    pub fn apply(self, root: &Path, cancel: &Cancellation) -> Result<String> {
        check_branch(root, &self.branch)?;
        if revision(root, "HEAD").as_deref() != Some(&self.head) {
            return Err(
                "The branch changed after the plan was prepared. Prepare the rebase again.".into(),
            );
        }
        let repo = repository::snapshot(root)?.ok_or("The repository is unavailable.")?;
        if !repo.entries.is_empty() || repo.operation.is_some() {
            return Err(
                "Finish the Git operation and commit or stash changes before rebasing.".into(),
            );
        }
        let mut todo = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
        let mut has_commit = false;
        for commit in self.commits {
            let action = commit.action;
            if !has_commit && matches!(action, RebaseAction::Squash | RebaseAction::Fixup) {
                return Err("Put a picked or edited commit before a squash or fixup.".into());
            }
            has_commit |= action != RebaseAction::Drop;
            writeln!(todo, "{} {}", action.label(), commit.id)
                .map_err(|error| error.to_string())?;
        }
        todo.flush().map_err(|error| error.to_string())?;
        let mut git = command(root);
        git.env("SILL_REBASE_TODO", todo.path())
            .env(
                "GIT_SEQUENCE_EDITOR",
                r#"sh -c 'cat "$SILL_REBASE_TODO" > "$1"' sill-rebase"#,
            )
            .env("GIT_EDITOR", "true")
            .args([
                "-c",
                "rebase.updateRefs=false",
                "rebase",
                "--interactive",
                "--no-autostash",
                "--no-autosquash",
                "--no-rebase-merges",
                &self.base,
            ]);
        execute(git, cancel)?;
        let repo = repository::snapshot(root)?.ok_or("The repository is unavailable.")?;
        if repo.operation.is_some() {
            Ok("Rebase paused. Edit the commit, then continue from Commit.".into())
        } else {
            Ok("Rebased current branch.".into())
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Account {
    #[serde(default)]
    pub login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub author: Option<Account>,
    pub is_draft: bool,
}

impl PullRequest {
    fn valid_url(&self) -> bool {
        url::Url::parse(&self.url).is_ok_and(|url| {
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some()
                && url.path().ends_with(&format!("/pull/{}", self.number))
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PullRequestDetail {
    pub head_ref_oid: String,
    #[serde(default)]
    pub status_check_rollup: Option<Vec<serde_json::Value>>,
    pub body: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub comments: Vec<ReviewComment>,
    pub reviews: Vec<ReviewComment>,
}

#[derive(Deserialize)]
pub(super) struct ReviewComment {
    pub author: Option<Account>,
    pub body: String,
    pub state: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum ReviewKind {
    #[default]
    Comment,
    Approve,
    RequestChanges,
}

impl ReviewKind {
    pub const ALL: [Self; 3] = [Self::Comment, Self::Approve, Self::RequestChanges];

    pub fn label(self) -> &'static str {
        match self {
            Self::Comment => "Comment",
            Self::Approve => "Approve",
            Self::RequestChanges => "Request changes",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct LineComment {
    pub path: String,
    pub line: u32,
    pub body: String,
}

#[derive(Debug)]
pub(super) struct Review {
    pub comments: Vec<LineComment>,
    pub head: String,
    pub url: String,
    pub body: String,
    pub kind: ReviewKind,
}

impl Review {
    pub fn apply(self, root: &Path, cancel: &Cancellation) -> Result<String> {
        let mut gh = github(root);
        if !self.comments.is_empty() {
            let url = url::Url::parse(&self.url).map_err(|e| e.to_string())?;
            let parts = url.path().trim_matches('/').split('/').collect::<Vec<_>>();
            let [owner, repo, "pull", number] = parts.as_slice() else {
                return Err("Invalid review URL.".into());
            };
            if ![owner, repo].iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }) || number.parse::<u64>().is_err()
            {
                return Err("Invalid repository or pull request.".into());
            }
            gh.args([
                "pr",
                "view",
                &self.url,
                "--json",
                "headRefOid",
                "--jq",
                ".headRefOid",
            ]);
            if String::from_utf8_lossy(&execute(gh, cancel)?).trim() != self.head {
                return Err(
                    "The branch changed. Refresh and review the new diff before submitting.".into(),
                );
            }
            let event = match self.kind {
                ReviewKind::Comment => "COMMENT",
                ReviewKind::Approve => "APPROVE",
                ReviewKind::RequestChanges => "REQUEST_CHANGES",
            };
            let comments = self
                .comments
                .iter()
                .map(|item| {
                    serde_json::json!({
                        "line": item.line,
                        "side": "RIGHT",
                        "path": item.path,
                        "body": item.body
                    })
                })
                .collect::<Vec<_>>();
            let body = serde_json::json!({
                "commit_id": self.head,
                "event": event,
                "body": self.body,
                "comments": comments
            });
            let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
            serde_json::to_writer(&mut file, &body).map_err(|e| e.to_string())?;
            let mut gh = github(root);
            gh.args([
                "api",
                "--hostname",
                url.host_str().ok_or("Missing GitHub host")?,
                "--method",
                "POST",
                &format!("repos/{owner}/{repo}/pulls/{number}/reviews"),
                "--input",
            ])
            .arg(file.path());
            execute(gh, cancel).map_err(|e| {
                format!("{e} Check GitHub before retrying to avoid duplicate reviews.")
            })?;
            return Ok("Submitted GitHub review and inline comments.".into());
        }
        let flag = match self.kind {
            ReviewKind::Comment => "--comment",
            ReviewKind::Approve => "--approve",
            ReviewKind::RequestChanges => "--request-changes",
        };
        gh.args(["pr", "review", &self.url, flag]);
        let mut body = None;
        if !self.body.trim().is_empty() {
            let mut file = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
            file.write_all(self.body.as_bytes())
                .map_err(|error| error.to_string())?;
            gh.arg("--body-file").arg(file.path());
            body = Some(file);
        }
        let result = execute(gh, cancel);
        drop(body);
        result?;
        Ok("Submitted GitHub review.".into())
    }
}

fn github(root: &Path) -> Command {
    let mut gh = Command::new("gh");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut gh);
    gh.current_dir(root)
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1");
    gh
}

pub(super) fn execute(command: Command, cancel: &Cancellation) -> Result<Vec<u8>> {
    execute_command(command, cancel, None)
}

pub(super) fn execute_with_output_limit(
    command: Command,
    cancel: &Cancellation,
    limit: usize,
) -> Result<Vec<u8>> {
    execute_command(command, cancel, Some(limit))
}

fn execute_command(
    mut command: Command,
    cancel: &Cancellation,
    limit: Option<usize>,
) -> Result<Vec<u8>> {
    if cancel.cancelled() {
        return Err("Git operation cancelled.".into());
    }
    let executable = command.get_program().to_string_lossy().into_owned();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound && executable == "gh" {
            "GitHub CLI is unavailable. Install gh and sign in with gh auth login, then reload."
                .into()
        } else {
            format!("Couldn’t start {executable}: {error}")
        }
    })?;
    let stdout = child.stdout.take().expect("piped output");
    let stderr = child.stderr.take().expect("piped errors");
    let stdout = std::thread::spawn(move || read_bounded(stdout, limit.unwrap_or(OUTPUT_LIMIT)));
    let stderr = std::thread::spawn(move || read_bounded(stderr, OUTPUT_LIMIT));
    let deadline = Instant::now() + TIMEOUT;
    let result = loop {
        if cancel.cancelled() || Instant::now() >= deadline {
            break Err(if cancel.cancelled() {
                "Git operation cancelled. Refresh to check the repository state.".to_owned()
            } else {
                format!("{executable} timed out. Check your connection or credentials and retry.")
            });
        }
        match crate::runner::observe_exit(&mut child) {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => break Err(error.to_string()),
        }
    };
    if result.is_err() {
        let _ = crate::runner::terminate(&mut child);
        let _ = child.wait();
    }
    let status = result?;
    let (mut stdout, stdout_truncated) = stdout
        .join()
        .map_err(|_| "Couldn’t read command output.")?
        .map_err(|error| error.to_string())?;
    let (mut stderr, stderr_truncated) = stderr
        .join()
        .map_err(|_| "Couldn’t read command errors.")?
        .map_err(|error| error.to_string())?;
    if stdout_truncated && limit.is_none() {
        stdout.extend_from_slice(b"\n[Output limited to 512 KiB.]\n");
    }
    if stderr_truncated {
        stderr.extend_from_slice(b"\n[Output limited to 512 KiB.]\n");
    }
    if status.success() {
        if stdout_truncated && let Some(limit) = limit {
            return Err(format!("Git output exceeded the {limit}-byte limit."));
        }
        Ok(stdout)
    } else {
        Err(repository::failure(&Output {
            status,
            stdout,
            stderr,
        }))
    }
}

fn read_bounded(mut reader: impl Read, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::new();
    reader
        .by_ref()
        .take((limit + 1) as u64)
        .read_to_end(&mut output)?;
    let truncated = output.len() > limit;
    if truncated {
        output.truncate(limit);
        io::copy(&mut reader, &mut io::sink())?;
    }
    Ok((output, truncated))
}
