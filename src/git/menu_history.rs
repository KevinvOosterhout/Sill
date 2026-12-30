use super::diff_view::Patch;
use super::{
    repository::{self, Result, command, display_text, path_from_git},
    workflows::{Cancellation, execute},
};
use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
    process::Command,
};

mod ui;
pub(super) use ui::Dialog;

const HISTORY_LIMIT: usize = 100;
const REF_LIMIT: usize = 300;
const LIMITED_OUTPUT: &[u8] = b"\n[Output limited to 512 KiB.]\n";
const LOG_FORMAT: &str = "--format=%x00%H%x00%h%x00%as%x00%an%x00%s%x00";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    CommitFile,
    Add,
    CompareHead,
    CompareRevision,
    CompareBranchOrTag,
    FileHistory,
    SelectionHistory,
}

impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::CommitFile => "Commit File",
            Self::Add => "Add",
            Self::CompareHead => "Compare with Repository Version",
            Self::CompareRevision => "Compare with Revision",
            Self::CompareBranchOrTag => "Compare with Branch or Tag",
            Self::FileHistory => "File History",
            Self::SelectionHistory => "History for Selection",
        }
    }
}

#[derive(Clone, Debug)]
struct Target {
    root: PathBuf,
    path: PathBuf,
}

impl Target {
    fn new(root: &Path, file: &Path) -> Option<Self> {
        let path = Self::relative(root, file)?;
        Some(Self {
            root: root.into(),
            path: path.into(),
        })
    }

    fn relative<'a>(root: &Path, file: &'a Path) -> Option<&'a Path> {
        let path = file.strip_prefix(root).ok()?;
        (!path.as_os_str().is_empty()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_))))
        .then_some(path)
    }

    fn git(&self) -> Command {
        let mut git = command(&self.root);
        git.arg("--literal-pathspecs");
        git
    }
}

#[derive(Debug)]
pub(super) struct Job {
    target: Target,
    preview: CommitPreview,
    message: String,
}

impl Job {
    pub fn changes_worktree(&self) -> bool {
        false
    }

    pub fn apply(
        self,
        project: &Path,
        root: Option<&Path>,
        cancel: &Cancellation,
    ) -> Result<String> {
        if root != Some(self.target.root.as_path())
            || repository::discover(project)?.as_deref() != root
        {
            return Err("The repository changed. Open Commit File again.".into());
        }
        let current = prepare_commit(&self.target, cancel)?;
        if current != self.preview {
            return Err("The file, index, or current branch changed. Open Commit File again to review the update.".into());
        }
        let message = self.message.trim();
        if message.is_empty() || current.patch.is_empty() {
            return Err("Review a changed file and enter a commit message.".into());
        }
        let mut git = self.target.git();
        git.args(["commit", "--only", "--message", message, "--"])
            .arg(&self.target.path);
        execute(git, cancel)?;
        Ok(format!("Committed {}.", self.target.path.display()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CommitPreview {
    head: String,
    branch: Vec<u8>,
    stage: Vec<u8>,
    patch: Patch,
}

fn prepare_commit(target: &Target, cancel: &Cancellation) -> Result<CommitPreview> {
    let mut git = target.git();
    git.args(["rev-parse", "--path-format=absolute", "--git-path", "index"]);
    let index = execute(git, cancel)?;
    let index = path_from_git(index.strip_suffix(b"\n").unwrap_or(&index))?;
    let git_dir = index
        .parent()
        .ok_or("Couldn’t locate this worktree’s Git directory.")?;
    if repository::detect_operation(git_dir).is_some() {
        return Err("Finish the Git operation in progress before committing a single file.".into());
    }
    let mut git = target.git();
    git.args(["ls-files", "--stage", "-z", "--"])
        .arg(&target.path);
    let stage = execute(git, cancel)?;
    if stage.is_empty() {
        return Err("Add this file to Git before committing it.".into());
    }
    if stage.ends_with(LIMITED_OUTPUT) || stage.iter().filter(|&&byte| byte == 0).count() != 1 {
        return Err("Resolve the file’s conflicts before committing it.".into());
    }
    let head = match repository::revision(&target.root, "HEAD") {
        Some(head) => head,
        None => {
            let mut git = target.git();
            git.args(["hash-object", "-t", "tree", "--stdin"]);
            object_id(&execute(git, cancel)?)?.to_owned()
        }
    };
    let mut git = target.git();
    git.args(["rev-parse", "--symbolic-full-name", "HEAD"]);
    let branch = execute(git, cancel).or_else(|error| {
        // An unborn branch has a symbolic HEAD before it can be resolved.
        let mut git = target.git();
        git.args(["symbolic-ref", "HEAD"]);
        execute(git, cancel).map_err(|_| error)
    })?;
    let patch = diff(target, &head, &["--full-index", "--binary"], cancel)?;
    if patch.as_bytes().ends_with(LIMITED_OUTPUT) {
        return Err("The selected file’s patch exceeds the review limit. Commit the file from the Commit tool window.".into());
    }
    Ok(CommitPreview {
        head,
        branch,
        stage,
        patch: Patch::new(patch),
    })
}

struct Comparison {
    reference: String,
    commit: String,
    patch: Patch,
}

fn compare(target: &Target, reference: &str, cancel: &Cancellation) -> Result<Comparison> {
    let reference = reference.trim();
    if reference.is_empty() || reference.len() > 1024 || reference.chars().any(char::is_control) {
        return Err("Enter a commit, tag, branch, or Git revision expression.".into());
    }
    let spec = format!("{reference}^{{commit}}");
    let mut git = target.git();
    git.args(["rev-parse", "--verify", "--end-of-options", &spec]);
    let output = execute(git, cancel)?;
    let commit = object_id(&output)?.to_owned();
    let mut index = target.git();
    index.args(["ls-files", "-z", "--"]).arg(&target.path);
    let patch = diff(target, &commit, &[], cancel)?;
    if patch.is_empty() && execute(index, cancel)?.is_empty() {
        return Err(
            "Git has no tracked version of this file at the chosen revision or in the index."
                .into(),
        );
    }
    Ok(Comparison {
        reference: reference.into(),
        commit,
        patch: Patch::new(patch),
    })
}

fn diff(target: &Target, commit: &str, flags: &[&str], cancel: &Cancellation) -> Result<String> {
    let mut git = target.git();
    git.args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
    ])
    .args(flags)
    .arg(commit)
    .arg("--")
    .arg(&target.path);
    execute(git, cancel).map(|bytes| display_text(&bytes))
}

struct Reference {
    name: String,
    full_name: String,
}

fn references(target: &Target, cancel: &Cancellation) -> Result<Vec<Reference>> {
    let mut git = target.git();
    git.arg("for-each-ref")
        .arg(format!("--count={REF_LIMIT}"))
        .args([
            "--format=%(refname)%00%(refname:short)",
            "refs/heads/",
            "refs/remotes/",
            "refs/tags/",
        ]);
    let output = execute(git, cancel)?;
    Ok(display_text(&output)
        .lines()
        .filter_map(|row| {
            let (full_name, name) = row.split_once('\0')?;
            Some(Reference {
                name: name.into(),
                full_name: full_name.into(),
            })
        })
        .collect())
}

struct Record {
    oid: String,
    short: String,
    date: String,
    author: String,
    subject: String,
    detail: Detail,
}

enum Detail {
    Paths(Vec<PathBuf>),
    Lines(Patch),
}

fn file_history(target: &Target, cancel: &Cancellation) -> Result<Vec<Record>> {
    let mut git = target.git();
    git.args([
        "log",
        "--follow",
        "--find-renames",
        "--no-show-signature",
        "--name-status",
        "-z",
    ])
    .arg(format!("--max-count={HISTORY_LIMIT}"))
    .arg(LOG_FORMAT)
    .arg("--")
    .arg(&target.path);
    if repository::revision(&target.root, "HEAD").is_none() {
        return Ok(Vec::new());
    }
    let output = execute(git, cancel)?;
    let mut fields = output.split(|&byte| byte == 0);
    let mut rows = Vec::new();
    while let Some(oid) = fields.find_map(|field| object_id(field).ok()) {
        let [Some(short), Some(date), Some(author), Some(subject)] =
            std::array::from_fn(|_| fields.next())
        else {
            break;
        };
        let Some(status) = fields.find(|field| !field.is_empty()) else {
            break;
        };
        let mut paths = Vec::new();
        let rename = matches!(
            status.strip_prefix(b"\n").unwrap_or(status).first(),
            Some(b'R' | b'C')
        );
        for _ in 0..(if rename { 2 } else { 1 }) {
            if let Some(path) = fields
                .next()
                .filter(|path| !path.is_empty() && !path.ends_with(LIMITED_OUTPUT))
            {
                paths.push(path_from_git(path)?);
            }
        }
        if !paths.is_empty() {
            rows.push(record(
                oid,
                short,
                date,
                author,
                subject,
                Detail::Paths(paths),
            ));
        }
    }
    Ok(rows)
}

fn line_history(
    target: &Target,
    lines: (usize, usize),
    cancel: &Cancellation,
) -> Result<Vec<Record>> {
    let head = repository::revision(&target.root, "HEAD")
        .ok_or("Commit the file before viewing line history.")?;
    let patch = diff(target, &head, &["--unified=0"], cancel)?;
    let (first, last) = head_lines(lines, &patch)?;
    let mut range = OsString::from(format!("{first},{last}:"));
    range.push(&target.path);
    let mut git = target.git();
    git.args([
        "log",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-show-signature",
    ])
    .arg(format!("--max-count={HISTORY_LIMIT}"))
    .arg(LOG_FORMAT)
    .arg("-L")
    .arg(range)
    .arg(head)
    .arg("--");
    let output = execute(git, cancel)?;
    let mut fields = output.split(|&byte| byte == 0);
    let mut rows = Vec::new();
    while let Some(oid) = fields.find_map(|field| object_id(field).ok()) {
        let [
            Some(short),
            Some(date),
            Some(author),
            Some(subject),
            Some(patch),
        ] = std::array::from_fn(|_| fields.next())
        else {
            break;
        };
        rows.push(record(
            oid,
            short,
            date,
            author,
            subject,
            Detail::Lines(Patch::new(display_text(patch))),
        ));
    }
    Ok(rows)
}

fn head_lines(lines: (usize, usize), patch: &str) -> Result<(usize, usize)> {
    let (first, last) = lines;
    if first == 0 || last < first {
        return Err("Select one or more lines in the editor.".into());
    }
    if patch.as_bytes().ends_with(LIMITED_OUTPUT) {
        return Err("The file’s changes exceed the line history limit.".into());
    }
    let mut offset = 0_isize;
    for hunk in patch.lines().filter_map(|line| line.strip_prefix("@@ ")) {
        let mut ranges = hunk.split_ascii_whitespace();
        let (_, old_count) = ranges
            .next()
            .and_then(|range| diff_range(range, '-'))
            .ok_or("Couldn’t determine the selected lines’ repository position.")?;
        let (new_start, new_count) = ranges
            .next()
            .and_then(|range| diff_range(range, '+'))
            .ok_or("Couldn’t determine the selected lines’ repository position.")?;
        let before_selection = if new_count == 0 {
            new_start < first
        } else {
            new_start.saturating_add(new_count) <= first
        };
        if before_selection {
            offset += old_count as isize - new_count as isize;
        } else if new_start <= last && (new_count != 0 || new_start < last) {
            return Err("The selected lines include uncommitted changes. Select unchanged lines or commit the file first.".into());
        } else {
            break;
        }
    }
    first
        .checked_add_signed(offset)
        .zip(last.checked_add_signed(offset))
        .ok_or("Couldn’t determine the selected lines’ repository position.".into())
}

fn diff_range(range: &str, sign: char) -> Option<(usize, usize)> {
    let range = range.strip_prefix(sign)?;
    match range.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((range.parse().ok()?, 1)),
    }
}

fn record(
    oid: &str,
    short: &[u8],
    date: &[u8],
    author: &[u8],
    subject: &[u8],
    detail: Detail,
) -> Record {
    Record {
        oid: oid.into(),
        short: display_text(short),
        date: display_text(date),
        author: display_text(author),
        subject: display_text(subject),
        detail,
    }
}

fn file_patch(
    target: &Target,
    oid: &str,
    paths: &[PathBuf],
    cancel: &Cancellation,
) -> Result<Patch> {
    let mut git = target.git();
    git.args([
        "show",
        "--format=fuller",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-show-signature",
        "--diff-merges=first-parent",
        "--find-renames",
        "--patch",
        oid,
        "--",
    ])
    .args(paths);
    execute(git, cancel).map(|bytes| Patch::new(display_text(&bytes)))
}

fn object_id(bytes: &[u8]) -> Result<&str> {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if !matches!(bytes.len(), 40 | 64) || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err("Git returned an invalid object ID.".into());
    }
    std::str::from_utf8(bytes).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    fn git(root: &Path, args: &[&str]) -> String {
        let output = command(root).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            display_text(&output.stderr)
        );
        display_text(&output.stdout)
    }

    fn repository() -> io::Result<tempfile::TempDir> {
        let repository = tempfile::tempdir()?;
        git(repository.path(), &["init", "-q"]);
        for (key, value) in [
            ("user.name", "Sill Test"),
            ("user.email", "sill@example.test"),
            ("commit.gpgSign", "false"),
            ("core.hooksPath", ".git/no-hooks"),
            ("core.autocrlf", "false"),
        ] {
            git(repository.path(), &["config", key, value]);
        }
        Ok(repository)
    }

    #[test]
    fn commits_only_the_reviewed_file_and_rejects_stale_contents() -> io::Result<()> {
        let directory = repository()?;
        let root = directory.path().canonicalize()?;
        let file = root.join("first[1].txt");
        let other = root.join("other.txt");
        fs::write(&file, "first\n")?;
        fs::write(&other, "second\n")?;
        git(&root, &["add", "--all"]);
        git(&root, &["commit", "-m", "Initial"]);
        fs::write(&file, "edited first\n")?;
        fs::write(&other, "staged second\n")?;
        git(&root, &["add", "--", "other.txt"]);

        let cancel = Cancellation::default();
        let target = Target::new(&root, &file).unwrap();
        let preview = prepare_commit(&target, &cancel).unwrap();
        assert!(preview.patch.text().contains("+edited first"));
        assert!(!preview.patch.text().contains("staged second"));
        fs::write(&file, "changed externally\n")?;
        let stale = Job {
            target: target.clone(),
            preview,
            message: "Only the first file".into(),
        };
        let error = stale.apply(&root, Some(&root), &cancel).unwrap_err();
        assert!(error.contains("changed"), "{error}");
        assert_eq!(git(&root, &["log", "-1", "--format=%s"]).trim(), "Initial");

        let job = Job {
            preview: prepare_commit(&target, &cancel).unwrap(),
            target,
            message: "Only the first file".into(),
        };
        job.apply(&root, Some(&root), &cancel).unwrap();
        assert_eq!(
            git(&root, &["show", "--format=", "--name-only", "HEAD"]).trim(),
            "first[1].txt"
        );
        assert_eq!(
            git(&root, &["diff", "--cached", "--name-only"]).trim(),
            "other.txt"
        );
        assert_eq!(fs::read_to_string(other)?, "staged second\n");
        Ok(())
    }

    #[test]
    fn follows_renames_compares_refs_and_maps_unchanged_selected_lines() -> io::Result<()> {
        let directory = repository()?;
        let root = directory.path().canonicalize()?;
        let old = "old.txt";
        let new = if cfg!(windows) {
            "moved file [1].txt"
        } else {
            "moved:file [*].txt"
        };
        fs::write(root.join(old), "alpha\nbeta\ngamma\ndelta\n")?;
        git(&root, &["add", "--all"]);
        git(&root, &["commit", "-m", "Initial"]);
        git(&root, &["mv", "--", old, new]);
        git(&root, &["commit", "-m", "Rename"]);
        git(&root, &["tag", "renamed"]);
        fs::write(root.join(new), "alpha\nupdated beta\ngamma\ndelta\n")?;
        git(&root, &["commit", "-am", "Edit line"]);
        fs::write(
            root.join(new),
            "new first\nalpha\nupdated beta\ngamma\ndelta\n",
        )?;

        let cancel = Cancellation::default();
        let target = Target::new(&root, &root.join(new)).unwrap();
        let revisions = file_history(&target, &cancel).unwrap();
        assert_eq!(
            revisions
                .iter()
                .map(|row| row.subject.as_str())
                .collect::<Vec<_>>(),
            ["Edit line", "Rename", "Initial"]
        );
        let Detail::Paths(paths) = &revisions[2].detail else {
            panic!("Expected paths for the original revision.");
        };
        let initial = file_patch(&target, &revisions[2].oid, paths, &cancel).unwrap();
        assert!(initial.text().contains("+beta"));
        let comparison = compare(&target, "renamed", &cancel).unwrap();
        assert!(comparison.patch.text().contains("-beta"));
        assert!(comparison.patch.text().contains("+new first"));
        assert!(
            references(&target, &cancel)
                .unwrap()
                .iter()
                .any(|reference| reference.full_name == "refs/tags/renamed")
        );
        let focused_lines = line_history(&target, (3, 3), &cancel).unwrap();
        assert_eq!(
            focused_lines
                .iter()
                .map(|row| row.subject.as_str())
                .collect::<Vec<_>>(),
            ["Edit line", "Initial"]
        );
        let Detail::Lines(patch) = &focused_lines[0].detail else {
            panic!("Expected the selected lines’ patch.");
        };
        assert!(patch.text().contains("+updated beta"));
        assert!(
            line_history(&target, (1, 3), &cancel)
                .err()
                .unwrap()
                .contains("uncommitted")
        );
        Ok(())
    }

    #[test]
    fn maps_line_ranges_across_insertions_and_deletions() {
        let patch = "@@ -1,2 +0,0 @@\n-a\n-b\n@@ -3,0 +2 @@\n+x\n@@ -6 +4,0 @@\n-e\n";
        assert_eq!(head_lines((1, 1), patch).unwrap(), (3, 3));
        assert_eq!(head_lines((3, 4), patch).unwrap(), (4, 5));
        assert_eq!(head_lines((5, 6), patch).unwrap(), (7, 8));
        assert!(head_lines((1, 3), patch).is_err());
        assert!(head_lines((3, 5), patch).is_err());
    }
}
