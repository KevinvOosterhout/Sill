use super::super::{
    repository::{Result, command, display_text, path_from_git},
    workflows::{Cancellation, execute_with_output_limit},
};
use std::path::{Path, PathBuf};

pub(in crate::git) struct Details {
    pub author: String,
    pub date: String,
    pub message: String,
    pub files: Vec<ChangedFile>,
}

pub(in crate::git) struct ChangedFile {
    pub status: char,
    pub path: PathBuf,
    pub previous: Option<PathBuf>,
}

impl ChangedFile {
    pub fn paths(&self) -> Vec<PathBuf> {
        self.previous
            .iter()
            .chain(std::iter::once(&self.path))
            .cloned()
            .collect()
    }
}

pub(in crate::git) fn load(root: &Path, id: &str, cancel: &Cancellation) -> Result<Details> {
    let mut git = command(root);
    git.args([
        "show",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-show-signature",
        "--no-notes",
        "--diff-merges=first-parent",
        "--find-renames",
        "--name-status",
        "-z",
        "--format=%an%x00%ai%x00%B%x00",
        id,
        "--",
    ]);
    let bytes = execute_with_output_limit(git, cancel, 1024 * 1024)?;
    let mut fields = bytes
        .split_inclusive(|&byte| byte == 0)
        .map(|field| field.strip_suffix(&[0]));
    let mut required = || {
        fields
            .next()
            .flatten()
            .ok_or("Git returned incomplete commit details.")
    };
    let author = display_text(required()?);
    let date = display_text(required()?);
    let message = display_text(required()?).trim_end().to_owned();

    let mut files = Vec::new();
    while let Some(status) = fields.next().flatten() {
        let status = status.strip_prefix(b"\n").unwrap_or(status);
        let Some(&kind) = status.first() else {
            continue;
        };
        let mut path = path_from_git(
            fields
                .next()
                .flatten()
                .ok_or("Git returned an incomplete changed path.")?,
        )?;
        let previous = if matches!(kind, b'R' | b'C') {
            let new = fields
                .next()
                .flatten()
                .ok_or("Git returned an incomplete renamed path.")?;
            Some(std::mem::replace(&mut path, path_from_git(new)?))
        } else {
            None
        };
        files.push(ChangedFile {
            status: char::from(kind),
            path,
            previous,
        });
    }
    Ok(Details {
        author,
        date,
        message,
        files,
    })
}
