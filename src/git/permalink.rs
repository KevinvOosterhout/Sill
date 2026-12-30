use super::{
    Cancellation, GitPanel, Provider, primary_remote,
    repository::{Result, command},
    workflows::execute_with_output_limit,
};
use crate::{
    editor::{Editor, MAX_FILE_BYTES, decode_source_text},
    history::line_changes,
};
use eframe::egui;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};
use url::Url;

pub(crate) struct PendingLink {
    path: PathBuf,
    revision: u64,
    selection: Option<Range<usize>>,
    head: String,
    cancel: Cancellation,
    result: Receiver<Result<Url>>,
}

impl Drop for PendingLink {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl GitPanel {
    pub(crate) fn prepare_link(
        &self,
        provider: Provider,
        editor: &Editor,
        ctx: &egui::Context,
    ) -> Result<PendingLink> {
        let repo = self
            .repository()
            .ok_or("Open a Git repository and retry.")?;
        let doc = editor
            .active_document()
            .ok_or("Open a file in the editor first.")?;
        let relative = doc
            .path
            .strip_prefix(&repo.root)
            .map_err(|_| "Open a file in this repository.")?;
        let path = relative
            .iter()
            .map(|name| name.to_str())
            .collect::<Option<Vec<_>>>()
            .ok_or("The file path must be valid UTF-8 to copy a link.")?
            .join("/");
        let head = repo
            .head
            .clone()
            .ok_or("Create a commit before copying a repository link.")?;
        let preferred = primary_remote(repo)
            .cloned()
            .ok_or("Add a remote under Git → Manage Remotes, then retry.")?;
        let lines = editor.selection_lines().unwrap_or_else(|| {
            let line = editor.cursor_position().unwrap_or((1, 1)).0;
            (line, line)
        });
        let (sender, result) = mpsc::channel();
        let cancel = Cancellation::default();
        let pending = PendingLink {
            path: doc.path.clone(),
            revision: doc.revision,
            selection: editor.active_selection_range(),
            head: head.clone(),
            cancel: cancel.clone(),
            result,
        };
        let text = doc.text.clone();
        let root = repo.root.clone();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::Builder::new()
            .name("sill-permalink".into())
            .spawn(move || {
                let result = (|| {
                    let mut remotes = command(&root);
                    remotes.args(["remote", "-v"]);
                    let output = execute_with_output_limit(remotes, &cancel, 64 * 1024)?;
                    let url =
                        provider.choose_remote(&String::from_utf8_lossy(&output), &preferred)?;
                    let committed = committed_text(&root, &head, &path, &cancel)?;
                    let lines = committed_lines(&committed, &text, lines)?;
                    provider.file_url(url, &head, &path, lines)
                })();
                if sender.send(result).is_ok() {
                    ctx.request_repaint_of(viewport);
                }
            })
            .map_err(|error| format!("Couldn’t start link lookup. Retry. {error}"))?;
        Ok(pending)
    }
}

impl PendingLink {
    pub(crate) fn poll(
        &self,
        git: &GitPanel,
        editor: &Editor,
        ctx: &egui::Context,
    ) -> Result<bool> {
        if !ctx.input(|input| input.focused)
            || !editor
                .active_document()
                .is_some_and(|doc| doc.path == self.path && doc.revision == self.revision)
            || editor.active_selection_range() != self.selection
            || git.repository().and_then(|repo| repo.head.as_ref()) != Some(&self.head)
        {
            return Ok(true);
        }
        match self.result.try_recv() {
            Ok(result) => {
                ctx.copy_text(result?.into());
                Ok(true)
            }
            Err(TryRecvError::Empty) => Ok(false),
            Err(TryRecvError::Disconnected) => {
                Err("Link lookup stopped. Copy the link again.".into())
            }
        }
    }
}

fn committed_text(root: &Path, head: &str, path: &str, cancel: &Cancellation) -> Result<String> {
    let mut blob = command(root);
    blob.env("GIT_NO_LAZY_FETCH", "1")
        .args(["cat-file", "blob", &format!("{head}:{path}")]);
    let bytes = execute_with_output_limit(blob, cancel, MAX_FILE_BYTES)
        .map_err(|_| "Couldn’t read this file at HEAD. Check that it’s committed and within the editor size limit.")?;
    let mut current = command(root);
    current.args(["rev-parse", "--verify", "HEAD"]);
    if execute_with_output_limit(current, cancel, 128)?.trim_ascii() != head.as_bytes() {
        return Err("The commit changed. Refresh Git and copy the link again.".into());
    }
    decode_source_text(&bytes).map_err(|_| "The committed file isn’t supported text.".into())
}

// Editor lines are inclusive and one-based. Diff hunks are half-open and zero-based.
fn committed_lines(
    before: &str,
    after: &str,
    (first, last): (usize, usize),
) -> Result<Option<(usize, usize)>> {
    if after.is_empty() || first > after.split_inclusive('\n').count() {
        return Ok(None);
    }
    let mut offset = 0;
    if before != after {
        for change in line_changes(before, after) {
            if change.new.end < first {
                offset = change.old.end as isize - change.new.end as isize;
            } else if change.new.start < last {
                return Err("These lines include uncommitted changes. Select unchanged lines or commit the changes first.".into());
            } else {
                break;
            }
        }
    }
    Ok(Some((
        first.saturating_add_signed(offset),
        last.saturating_add_signed(offset),
    )))
}

impl Provider {
    fn choose_remote(self, remotes: &str, preferred: &str) -> Result<Url> {
        let mut matches = remotes.lines().filter_map(|line| {
            let (name, remote) = line.split_once('\t')?;
            let url = self.repository_url(remote.strip_suffix(" (push)")?)?;
            Some((name, url))
        });
        let mut fallback = None;
        for (name, url) in &mut matches {
            if name == preferred {
                return Ok(url);
            }
            if fallback.is_none() || name == "origin" {
                fallback = Some(url);
            }
        }
        fallback.ok_or_else(|| {
            format!(
                "Add an SSH or HTTPS remote for {} under Git → Manage Remotes, then retry.",
                self.host()
            )
        })
    }

    fn file_url(
        self,
        mut url: Url,
        head: &str,
        path: &str,
        lines: Option<(usize, usize)>,
    ) -> Result<Url> {
        let route: &[&str] = match self {
            Self::GitHub => &["blob"],
            Self::GitLab => &["-", "blob"],
            Self::Bitbucket => &["src"],
        };
        url.path_segments_mut()
            .map_err(|_| "Invalid repository URL.")?
            .extend(route)
            .push(head)
            .extend(path.split('/'));
        if let Some((first, last)) = lines {
            let fragment = match self {
                Self::Bitbucket if first == last => format!("lines-{first}"),
                Self::Bitbucket => format!("lines-{first}:{last}"),
                _ if first == last => format!("L{first}"),
                Self::GitHub => format!("L{first}-L{last}"),
                Self::GitLab => format!("L{first}-{last}"),
            };
            url.set_fragment(Some(&fragment));
        }
        Ok(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permalink_hosts_paths_and_line_anchors() {
        for (provider, remote, base, single, multiple) in [
            (
                Provider::GitHub,
                "git@github.com:org/repo.git",
                "https://github.com/org/repo/blob",
                "L2",
                "L2-L4",
            ),
            (
                Provider::GitLab,
                "ssh://git@gitlab.com/org/sub/repo.git",
                "https://gitlab.com/org/sub/repo/-/blob",
                "L2",
                "L2-4",
            ),
            (
                Provider::Bitbucket,
                "https://user:token@bitbucket.org/team/repo.git",
                "https://bitbucket.org/team/repo/src",
                "lines-2",
                "lines-2:4",
            ),
        ] {
            let url = provider.repository_url(remote).unwrap();
            for (lines, suffix) in [
                (Some((2, 2)), format!("#{single}")),
                (Some((2, 4)), format!("#{multiple}")),
                (None, String::new()),
            ] {
                let link = provider
                    .file_url(url.clone(), "abc", "dir/a #?%é.rs", lines)
                    .unwrap();
                assert_eq!(
                    link.as_str(),
                    format!("{base}/abc/dir/a%20%23%3F%25%C3%A9.rs{suffix}")
                );
            }
        }
    }

    #[test]
    fn permalink_uses_matching_remote_without_exposing_credentials() {
        let remotes = "origin\tgit@github.com:me/repo.git (push)\nmirror\tgit@bitbucket.org:team/repo.git (push)\nupstream\tgit@bitbucket.org:team/shared.git (push)\n";
        let provider = Provider::Bitbucket;
        assert_eq!(
            provider
                .choose_remote(remotes, "upstream")
                .unwrap()
                .as_str(),
            "https://bitbucket.org/team/shared"
        );
        assert_eq!(
            provider.choose_remote(remotes, "origin").unwrap().as_str(),
            "https://bitbucket.org/team/repo"
        );
        let bad = "origin\thttps://user:token@bitbucket.org.example/a/b (push)\n";
        assert!(
            !provider
                .choose_remote(bad, "origin")
                .unwrap_err()
                .contains("token")
        );
        assert!(
            provider
                .repository_url("git@bitbucket.org:org/group/repo.git")
                .is_none()
        );
    }

    #[test]
    fn permalink_maps_only_contiguous_committed_lines() {
        let before = "one\ntwo\nthree\nfour\n";
        let after = "zero\none\ntwo\nfour\n";
        assert_eq!(
            committed_lines(before, after, (2, 3)).unwrap(),
            Some((1, 2))
        );
        assert_eq!(
            committed_lines(before, after, (4, 4)).unwrap(),
            Some((4, 4))
        );
        assert!(committed_lines(before, after, (1, 1)).is_err());
        assert!(committed_lines(before, after, (3, 4)).is_err());
        assert!(committed_lines(before, "new\ntwo\nthree\nfour\n", (1, 2)).is_err());
        assert_eq!(committed_lines(before, after, (5, 5)).unwrap(), None);
    }
}
