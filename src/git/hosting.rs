use super::{Cancellation, GitPanel, primary_remote, repository, workflows};
use crate::theme::dialog;
use eframe::egui;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderAction {
    Pull,
    Merge,
    List,
}

impl ProviderAction {
    fn title(self) -> &'static str {
        match self {
            Self::Pull => "Create GitHub Pull Request",
            Self::Merge => "Create GitLab Merge Request",
            Self::List => "View GitLab Merge Requests",
        }
    }

    fn destination(self, remote: &str, branch: &str) -> Option<Url> {
        let provider = match self {
            Self::Pull => Provider::GitHub,
            Self::Merge | Self::List => Provider::GitLab,
        };
        let mut url = provider.repository_url(remote)?;
        match self {
            Self::Pull => {
                url.path_segments_mut()
                    .ok()?
                    .push("compare")
                    .extend(branch.split('/'));
                url.query_pairs_mut().append_pair("expand", "1");
            }
            Self::Merge | Self::List => {
                url.path_segments_mut()
                    .ok()?
                    .extend(["-", "merge_requests"]);
                if self == Self::Merge {
                    url.path_segments_mut().ok()?.push("new");
                    url.query_pairs_mut()
                        .append_pair("merge_request[source_branch]", branch);
                }
            }
        }
        Some(url)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Provider {
    GitHub,
    GitLab,
    Bitbucket,
}

impl Provider {
    pub(super) fn host(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::GitLab => "gitlab.com",
            Self::Bitbucket => "bitbucket.org",
        }
    }

    pub(crate) fn repository_url(self, remote: &str) -> Option<Url> {
        let host = self.host();
        let parsed;
        let path = if let Some(path) = remote.strip_prefix(&format!("git@{host}:")) {
            path
        } else {
            parsed = Url::parse(remote).ok()?;
            if !matches!(parsed.scheme(), "https" | "ssh") || parsed.host_str()? != host {
                return None;
            }
            parsed.path().trim_start_matches('/')
        };
        let path = path.trim_end_matches('/');
        let parts: Vec<_> = path
            .strip_suffix(".git")
            .unwrap_or(path)
            .split('/')
            .collect();
        if parts.len() < 2
            || self != Self::GitLab && parts.len() != 2
            || parts.iter().any(|name| {
                matches!(*name, "" | "." | "..")
                    || !name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            })
        {
            return None;
        }
        let mut url = Url::parse(&format!("https://{host}")).ok()?;
        url.path_segments_mut().ok()?.extend(parts);
        Some(url)
    }
}

pub(super) struct Dialog {
    action: ProviderAction,
    cancel: Cancellation,
    pending: Receiver<Result<Url, String>>,
    result: Option<Result<Url, String>>,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl GitPanel {
    pub(crate) fn open_hosting(&mut self, action: ProviderAction, ctx: &egui::Context) {
        let (sender, pending) = mpsc::channel();
        let cancel = Cancellation::default();
        self.hosting = Some(Dialog {
            action,
            pending,
            result: None,
            cancel: cancel.clone(),
        });
        let Some((repo, remote)) = self
            .repository()
            .and_then(|repo| Some((repo, primary_remote(repo)?)))
        else {
            let _ = sender.send(Err(
                "Configure a remote under Git → Manage Remotes, then retry.".into(),
            ));
            return;
        };
        if action != ProviderAction::List && (repo.detached || repo.head.is_none()) {
            let _ = sender.send(Err(
                "Check out a branch with a commit and push it first.".into()
            ));
            return;
        }
        let branch = repo
            .push_target
            .as_deref()
            .and_then(|s| s.strip_prefix("refs/heads/"))
            .unwrap_or(&repo.branch)
            .to_owned();
        let mut command = repository::command(&repo.root);
        command.args(["remote", "get-url", "--push", "--", remote]);
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::spawn(move || {
            let result = workflows::execute_with_output_limit(command, &cancel, 8192).ok()
                .and_then(|out| action.destination(std::str::from_utf8(&out).ok()?.trim(), &branch))
                .ok_or_else(|| "Check the upstream or default remote in Manage Remotes. Use an SSH or HTTPS URL for the selected provider on github.com or gitlab.com.".to_owned());
            if sender.send(result).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        });
    }

    pub(super) fn hosting_dialog(&mut self, ctx: &egui::Context) {
        let Some(state) = self.hosting.as_mut() else {
            return;
        };
        if state.result.is_none() {
            state.result = match state.pending.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err(
                    "Remote lookup stopped. Retry to read the remote.".into(),
                )),
                Err(TryRecvError::Empty) => None,
            };
        }
        let action = state.action;
        let mut retry = false;
        let response = dialog::show(ctx, egui::Id::new("git-hosting"), 480., |ui| {
            let close = dialog::header(ui, action.title());
            match &state.result {
                None => {
                    ui.spinner();
                }
                Some(Err(error)) => {
                    ui.label(error);
                    retry = ui.button("Retry").clicked();
                }
                Some(Ok(url)) => {
                    if action != ProviderAction::List {
                        ui.label("Push your branch first. Review and submit the request in your browser.");
                    }
                    ui.hyperlink(url.as_str());
                    if ui.button("Copy link").clicked() {
                        ui.ctx().copy_text(url.to_string());
                    }
                }
            }
            close
        });
        if response.inner || response.should_close() {
            self.hosting = None;
        } else if retry {
            self.open_hosting(action, ctx);
        }
    }
}

#[test]
fn hosting_links_strip_credentials_and_quote_branches() {
    assert_eq!(
        ProviderAction::Pull
            .destination("https://user:token@github.com/org/repo.git", "work/a#b")
            .unwrap()
            .as_str(),
        "https://github.com/org/repo/compare/work/a%23b?expand=1"
    );
    assert_eq!(
        ProviderAction::Merge
            .destination("git@gitlab.com:org/team/repo.git", "a&b")
            .unwrap()
            .as_str(),
        "https://gitlab.com/org/team/repo/-/merge_requests/new?merge_request%5Bsource_branch%5D=a%26b"
    );
    assert!(
        ProviderAction::List
            .destination("https://gitlab.com.example/a/b", "")
            .is_none()
    );
}
