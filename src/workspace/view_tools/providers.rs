use super::jobs::{capture, command};
use crate::runner::{RunConfig, RunKind};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TaskKind {
    Npm,
    Gulp,
    Grunt,
}

impl TaskKind {
    pub(super) fn program(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Gulp => "gulp",
            Self::Grunt => "grunt",
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Gulp => "Gulp",
            Self::Grunt => "Grunt",
        }
    }
}

pub(super) fn discover_tasks(
    root: &Path,
    folder: &str,
    kind: TaskKind,
    configured: Vec<RunConfig>,
    canceled: &AtomicBool,
) -> Result<Vec<RunConfig>, String> {
    if kind == TaskKind::Npm {
        let mut scripts = BTreeMap::new();
        // Keep the configured command when it refers to the same script and package.
        for config in crate::project::detect_configs(root)
            .into_iter()
            .chain(configured)
        {
            if let Some(script) = node_script(&config) {
                let folder = root.join(&config.cwd).canonicalize().ok();
                if let Some(folder) = folder.filter(|folder| folder.starts_with(root)) {
                    scripts.insert((folder, script.to_owned()), config);
                }
            }
        }
        let scripts = scripts.into_values().take(500).collect::<Vec<_>>();
        return Ok(scripts);
    }

    let folder = root
        .join(folder.trim())
        .canonicalize()
        .map_err(|error| format!("Couldn’t open the task directory. {error}"))?;
    if !folder.starts_with(root) || !folder.is_dir() {
        return Err("Choose a task directory inside the project.".into());
    }
    let program = runner(root, &folder, kind.program());
    let mut listing = command(&folder, &program);
    listing.arg("--no-color").arg(match kind {
        TaskKind::Gulp => "--tasks-simple",
        TaskKind::Grunt => "--help",
        TaskKind::Npm => unreachable!(),
    });
    let text = capture(&mut listing, &[], 256 * 1024, canceled)
        .map_err(|error| format!("Couldn’t load {} tasks. {error}", kind.title()))?;
    let text = String::from_utf8_lossy(&text);
    let names = match kind {
        TaskKind::Gulp => gulp_names(&text),
        TaskKind::Grunt => grunt_names(&text),
        TaskKind::Npm => unreachable!(),
    };
    Ok(names
        .into_iter()
        .map(|name| RunConfig {
            name: format!("{} · {name}", kind.title()),
            kind: RunKind::Run,
            program: program.to_string_lossy().into_owned(),
            args: vec![name],
            cwd: folder.clone(),
            env: BTreeMap::new(),
            env_files: Vec::new(),
            inherit_env: true,
        })
        .collect())
}

fn node_script(config: &RunConfig) -> Option<&str> {
    let program = Path::new(&config.program).file_stem()?.to_str()?;
    match config.args.as_slice() {
        [operation, script, ..]
            if matches!(program, "npm" | "yarn" | "pnpm" | "bun") && operation == "run" =>
        {
            Some(script)
        }
        _ => None,
    }
}

fn runner(root: &Path, folder: &Path, name: &str) -> PathBuf {
    #[cfg(windows)]
    let executable = format!("{name}.cmd");
    #[cfg(not(windows))]
    let executable = name.to_owned();
    for ancestor in folder.ancestors().take_while(|path| path.starts_with(root)) {
        let local = ancestor.join("node_modules").join(".bin").join(&executable);
        if local.is_file() {
            return local;
        }
    }
    executable.into()
}

fn task_name(input: &str) -> bool {
    !input.is_empty()
        && input.len() <= 150
        && !input.starts_with('-')
        && input
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_:./".contains(&byte))
}

fn gulp_names(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| task_name(line))
        .take(500)
        .map(str::to_owned)
        .collect()
}

fn grunt_names(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .skip_while(|line| line.trim() != "Available tasks")
        .skip(1)
        .skip_while(|line| line.trim().is_empty())
        .take_while(|line| line.starts_with(char::is_whitespace) && !line.trim().is_empty())
        .filter_map(|line| {
            let (task, description) = line.trim().split_once(char::is_whitespace)?;
            (task_name(task) && !description.trim().is_empty()).then_some(task.to_owned())
        })
        .take(500)
        .collect()
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum MergeFilter {
    #[default]
    Open,
    Merged,
    Closed,
    All,
}

impl MergeFilter {
    pub(super) const ITEMS: [Self; 4] = [Self::Open, Self::Merged, Self::Closed, Self::All];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
            Self::All => "All",
        }
    }
}

#[derive(Deserialize)]
pub(super) struct MergeRequest {
    pub(super) iid: u64,
    pub(super) title: String,
    #[serde(default)]
    pub(super) state: String,
    #[serde(default)]
    pub(super) source_branch: String,
    #[serde(default)]
    pub(super) target_branch: String,
    #[serde(default)]
    pub(super) web_url: String,
}

impl MergeRequest {
    pub(super) fn url(&self) -> Option<String> {
        let url = url::Url::parse(&self.web_url).ok()?;
        (matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none())
        .then(|| url.into())
    }
}

pub(super) const MERGE_PAGE_SIZE: usize = 50;

pub(super) fn merge_requests(
    root: &Path,
    filter: MergeFilter,
    page: u32,
    canceled: &AtomicBool,
) -> Result<Vec<MergeRequest>, String> {
    let mut query = command(root, "glab");
    query.env("GLAB_PROMPT_DISABLED", "1").args([
        "mr",
        "list",
        "--output",
        "json",
        "--per-page",
        &MERGE_PAGE_SIZE.to_string(),
        "--page",
        &page.to_string(),
    ]);
    match filter {
        MergeFilter::Open => &mut query,
        MergeFilter::Closed => query.arg("--closed"),
        MergeFilter::Merged => query.arg("--merged"),
        MergeFilter::All => query.arg("--all"),
    };
    let bytes = capture(&mut query, &[], 1024 * 1024, canceled).map_err(|_| {
        "Couldn’t load merge requests. Check that glab is installed and authenticated for this project's GitLab remote."
            .to_owned()
    })?;
    let items = serde_json::from_slice::<Vec<MergeRequest>>(&bytes)
        .map_err(|error| format!("Couldn’t decode the GitLab merge request list. {error}"))?;
    Ok(items.into_iter().take(MERGE_PAGE_SIZE).collect())
}

pub(super) struct SettingsChange {
    pub(super) commit: String,
    pub(super) date: String,
    pub(super) subject: String,
}

pub(super) fn settings_history(
    root: &Path,
    canceled: &AtomicBool,
) -> Result<Vec<SettingsChange>, String> {
    let mut git = command(root, "git");
    let bytes = capture(
        git.args([
            "--no-pager",
            "log",
            "-100",
            "--no-show-signature",
            "--format=%H%x09%as%x09%s",
            "--",
            ".sill/",
        ]),
        &[],
        256 * 1024,
        canceled,
    )
    .map_err(|_| {
        "Couldn’t read Git history for .sill. Local project history is still available.".to_owned()
    })?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut words = line.splitn(3, '\t');
            let commit = words.next()?;
            if !matches!(commit.len(), 40 | 64)
                || !commit.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return None;
            }
            Some(SettingsChange {
                commit: commit.to_owned(),
                date: words.next()?.to_owned(),
                subject: words.next()?.to_owned(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_task_names_without_running_or_installing_them() {
        assert_eq!(
            gulp_names("clean\nbuild:assets\n--debug\n[clock] Loaded settings\n"),
            BTreeSet::from(["build:assets".into(), "clean".into()])
        );
        assert_eq!(
            grunt_names(
                "Options\n  --help  show help\n\nAvailable tasks\n\n  default  Alias for build\n  build    Build it\n\nOther help\n"
            ),
            BTreeSet::from(["build".into(), "default".into()])
        );
    }

    #[test]
    fn merge_links_allow_only_browser_urls_without_credentials() -> Result<(), serde_json::Error> {
        let mut item: MergeRequest = serde_json::from_str(
            r#"{"iid":3,"title":"Fix","web_url":"https://git.example/acme/app/-/merge_requests/3"}"#,
        )?;
        assert!(item.url().is_some());
        item.web_url = "https://user:token@git.example/a".into();
        assert!(item.url().is_none());
        item.web_url = "javascript:alert(1)".into();
        assert!(item.url().is_none());
        Ok(())
    }
}
