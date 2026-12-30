use super::super::view_tools::jobs::{capture, command};
use Provider::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use std::{path::Path, sync::atomic::AtomicBool};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::workspace) enum Provider {
    #[default]
    GitHub,
    GitLab,
    Bitbucket,
    CircleCI,
}
impl Provider {
    pub fn token(self) -> &'static str {
        match self {
            GitHub => "GH_TOKEN",
            GitLab => "GITLAB_TOKEN",
            Bitbucket => "BITBUCKET_TOKEN",
            CircleCI => "CIRCLE_TOKEN",
        }
    }
    pub fn host(self) -> &'static str {
        match self {
            GitHub => "github.com",
            GitLab => "gitlab.com",
            Bitbucket => "bitbucket.org",
            CircleCI => "circleci.com",
        }
    }
    pub fn validate(self, repo: &str) -> Result<(), String> {
        let count = repo.split('/').count();
        if repo.len() > 260
            || repo.split('/').any(|s| {
                matches!(s, "" | "." | "..")
                    || !s
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-.~".contains(&c))
            })
            || !match self {
                GitLab => count >= 2,
                CircleCI => count == 3,
                _ => count == 2,
            }
        {
            let help = if self == CircleCI {
                "Enter your CircleCI project slug, for example gh/org/repo, bb/team/repo or circleci/org-id/project-id."
            } else {
                "Enter owner/repository without a URL."
            };
            return Err(help.into());
        }
        Ok(())
    }
    fn base(self, repo: &str) -> String {
        match self {
            GitHub => format!("https://api.github.com/repos/{repo}"),
            GitLab => format!(
                "https://gitlab.com/api/v4/projects/{}",
                repo.replace('/', "%2F")
            ),
            Bitbucket => format!("https://api.bitbucket.org/2.0/repositories/{repo}"),
            CircleCI => "https://circleci.com/api".into(),
        }
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Account {
    pub provider: Provider,
    pub repo: String,
    pub alias: String,
}
impl Account {
    pub fn variable(&self) -> String {
        let default = self.provider.token();
        if self.alias.is_empty() {
            default.into()
        } else {
            format!("{default}_{}", self.alias)
        }
    }
    pub fn key(&self) -> String {
        format!("{:?}/{}/{}", self.provider, self.repo, self.alias)
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Draft {
    pub key: String,
    pub id: String,
    pub head: String,
    pub file: String,
    pub old: String,
    pub line: u64,
    pub body: String,
}
#[derive(Clone, Default)]
pub(super) struct Row {
    pub id: String,
    pub label: String,
    pub parent: String,
    pub failed: bool,
    pub revision: String,
}
pub(super) struct Diff {
    pub id: String,
    pub head: String,
    pub lines: Vec<DiffLine>,
}
pub(super) struct DiffLine {
    pub text: String,
    pub anchor: Option<(String, String, u64)>,
}
pub(super) fn lines(text: &str) -> Result<Vec<DiffLine>, String> {
    let mut old = String::new();
    let mut file = String::new();
    let mut line = None;
    let mut out = vec![];
    for s in text.lines() {
        if out.len() >= 30000 || s.len() > 16384 {
            return Err("Diff too large. Review this request in the provider UI.".into());
        }
        if s.starts_with("diff --git ") {
            line = None;
            file.clear();
            old.clear();
        }
        if s.starts_with("@@ ") {
            line = s
                .split_whitespace()
                .nth(2)
                .and_then(|n| n.strip_prefix('+'))
                .and_then(|n| n.split(',').next()?.parse().ok());
        } else if line.is_none() {
            if let Some(name) = s.strip_prefix("--- a/") {
                old = name.trim_end().into();
            }
            if let Some(name) = s.strip_prefix("+++ b/") {
                file = name.trim_end().into();
            }
        }
        let mut anchor = None;
        if let Some(n) = &mut line
            && s.starts_with(['+', ' '])
        {
            if s.starts_with('+') && !file.is_empty() {
                anchor = Some((
                    file.clone(),
                    if old.is_empty() {
                        file.clone()
                    } else {
                        old.clone()
                    },
                    *n,
                ));
            }
            *n += 1;
        }
        out.push(DiffLine {
            text: s.into(),
            anchor,
        });
    }
    Ok(out)
}

#[derive(Clone)]
pub(super) enum Query {
    Identify,
    Origin,
    Reviews,
    Review(String),
    Create {
        from: String,
        to: String,
        title: String,
        body: String,
    },
    Comment(Draft),
    Approve(String, String),
    Pipelines,
    Workflows(String),
    Jobs(String),
    Log(Row, u32, bool),
    Retry(Row),
}
pub(super) enum Output {
    Origin(Provider, String),
    Message(String),
    List(Vec<Row>),
    Review(Diff),
    Log(String),
    Posted(String),
}
#[cfg(test)]
type Transport = dyn Fn(&str, Option<V>, bool) -> Result<String, String>;
pub(super) struct Api<'a> {
    pub root: &'a Path,
    pub account: &'a Account,
    pub cancel: &'a AtomicBool,
    #[cfg(test)]
    pub mock: Option<&'a Transport>,
}

fn field(v: &V, key: &str) -> String {
    match v.pointer(key) {
        Some(V::String(s)) => s.clone(),
        Some(V::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}
fn segment(v: &str) -> String {
    url::form_urlencoded::byte_serialize(v.as_bytes()).collect()
}
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}
impl Api<'_> {
    fn request(&self, path: &str, data: Option<V>, diff: bool) -> Result<String, String> {
        let p = self.account.provider;
        let url = if path == "@me" {
            match p {
                GitHub => "https://api.github.com/user",
                GitLab => "https://gitlab.com/api/v4/user",
                Bitbucket => "https://api.bitbucket.org/2.0/user",
                CircleCI => "https://circleci.com/api/v2/me",
            }
            .into()
        } else {
            format!("{}{path}", p.base(&self.account.repo))
        };
        #[cfg(test)]
        if let Some(mock) = self.mock {
            return mock(&url, data, diff);
        }
        if !self
            .account
            .alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err("Account suffix must be letters, digits or underscores.".into());
        }
        let variable = self.account.variable();
        let token = std::env::var(&variable)
            .ok()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .ok_or_else(|| {
                format!("Set {variable} in Sill’s environment and restart, or select a different account.")
            })?;
        let header = match p {
            CircleCI if !path.starts_with("/v3/") => format!("Circle-Token: {token}"),
            GitLab => format!("PRIVATE-TOKEN: {token}"),
            Bitbucket if token.contains(':') => {
                format!("Authorization: Basic {}", STANDARD.encode(token))
            }
            _ => format!("Authorization: Bearer {token}"),
        };
        let mut config = format!("header = {}\n", quoted(&header));
        if let Some(data) = data {
            config += &format!(
                "header = \"Content-Type: application/json\"\ndata-binary = {}\n",
                quoted(&data.to_string())
            );
        }
        let mut cmd = command(self.root, "curl");
        cmd.args([
            "-q",
            "--silent",
            "--show-error",
            "--globoff",
            "--proto",
            "=https",
            "--max-time",
            "25",
            "--max-filesize",
            "4194304",
            "--config",
            "-",
            "--write-out",
            "\n%{http_code}",
        ]);
        if p == GitHub && diff {
            cmd.args(["-H", "Accept: application/vnd.github.diff"]);
        }
        if (p == GitHub && path.ends_with("/logs")) || (p == Bitbucket && diff) {
            cmd.args(["--location", "--max-redirs", "3", "--proto-redir", "=https"]);
        }
        let bytes = capture(cmd.arg(url), config.as_bytes(), 4_194_320, self.cancel)
            .map_err(|_| "Request stopped or exceeded the time or size limit. Check curl, connectivity and provider status.".to_string())?;
        let text = String::from_utf8_lossy(&bytes);
        let (body, code) = text.rsplit_once('\n').ok_or("Missing HTTP response")?;
        if !code.starts_with('2') {
            return Err(format!(
                "{p:?} returned HTTP {code}. Verify the project, account permissions and current request state before retrying."
            ));
        }
        Ok(body.into())
    }
    fn get(&self, path: &str) -> Result<V, String> {
        serde_json::from_str(&self.request(path, None, false)?)
            .map_err(|_| "Unexpected provider response. Refresh to retry.".into())
    }
    fn post(&self, path: &str, data: V) -> Result<V, String> {
        let response = self.request(path, Some(data), false)?;
        Ok(serde_json::from_str(&response).unwrap_or_default())
    }
    fn revision(&self, id: &str) -> Result<(String, V), String> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Invalid review ID.".into());
        }
        let (path, key) = match self.account.provider {
            GitHub => (format!("/pulls/{id}"), "/head/sha"),
            GitLab => (format!("/merge_requests/{id}"), "/sha"),
            Bitbucket => (format!("/pullrequests/{id}"), "/source/commit/hash"),
            CircleCI => return Err("Select a repository provider.".into()),
        };
        let item = self.get(&path)?;
        let head = field(&item, key);
        if head.is_empty() {
            return Err("No review revision available.".into());
        }
        Ok((head, item))
    }
    fn check(&self, id: &str, head: &str) -> Result<V, String> {
        let (now, item) = self.revision(id)?;
        if now != head {
            return Err("The branch changed. Reload the diff and review your draft.".into());
        }
        Ok(item)
    }

    pub fn run(&self, q: Query) -> Result<Output, String> {
        let p = self.account.provider;
        let repo = &self.account.repo;
        if !matches!(q, Query::Identify | Query::Origin) {
            p.validate(repo)?;
        }
        match q {
            Query::Origin => {
                let bytes = capture(
                    command(self.root, "git").args(["remote", "get-url", "origin"]),
                    &[],
                    4096,
                    self.cancel,
                )?;
                let remote = String::from_utf8_lossy(&bytes);
                for (provider, host) in [
                    (GitHub, crate::git::Provider::GitHub),
                    (GitLab, crate::git::Provider::GitLab),
                    (Bitbucket, crate::git::Provider::Bitbucket),
                ] {
                    if let Some(url) = host.repository_url(remote.trim()) {
                        return Ok(Output::Origin(
                            provider,
                            url.path().trim_matches('/').into(),
                        ));
                    }
                }
                Err("Enter the project manually. Origin is missing or unsupported.".into())
            }
            Query::Identify => {
                let user = self.get("@me")?;
                let name = ["/login", "/username", "/name", "/display_name", "/id"]
                    .into_iter()
                    .map(|k| field(&user, k))
                    .find(|n| !n.is_empty())
                    .unwrap_or_default();
                Ok(Output::Message(format!(
                    "Authenticated with {p:?} as {name}"
                )))
            }
            Query::Reviews => {
                let (path, key, id) = match p {
                    GitHub => ("/pulls?state=open&per_page=50", "", "/number"),
                    GitLab => ("/merge_requests?state=opened&per_page=50", "", "/iid"),
                    Bitbucket => ("/pullrequests?state=OPEN&pagelen=50", "/values", "/id"),
                    CircleCI => return Err("Select a repository provider.".into()),
                };
                let response = self.get(path)?;
                Ok(Output::List(
                    array(&response, key)?
                        .iter()
                        .map(|v| Row {
                            id: field(v, id),
                            label: field(v, "/title"),
                            ..Default::default()
                        })
                        .collect(),
                ))
            }
            Query::Review(id) => {
                let (head, _) = self.revision(&id)?;
                let path = match p {
                    GitHub => format!("/pulls/{id}"),
                    GitLab => format!("/merge_requests/{id}/raw_diffs"),
                    Bitbucket => format!("/pullrequests/{id}/diff"),
                    CircleCI => unreachable!(),
                };
                let diff = self.request(&path, None, true)?;
                self.check(&id, &head)?;
                Ok(Output::Review(Diff {
                    id,
                    head,
                    lines: lines(&diff)?,
                }))
            }
            Query::Create {
                from,
                to,
                title,
                body,
            } => {
                let (path, data) = match p {
                    GitHub => (
                        "/pulls",
                        json!({"head":from,"base":to,"title":title,"body":body}),
                    ),
                    GitLab => (
                        "/merge_requests",
                        json!({"source_branch":from,"target_branch":to,"title":title,"description":body}),
                    ),
                    Bitbucket => (
                        "/pullrequests",
                        json!({"source":{"branch":{"name":from}},"destination":{"branch":{"name":to}},"title":title,"description":body}),
                    ),
                    CircleCI => return Err("Select a repository provider.".into()),
                };
                let result = self.post(path, data)?;
                let url = field(
                    &result,
                    match p {
                        GitHub => "/html_url",
                        GitLab => "/web_url",
                        _ => "/links/html/href",
                    },
                );
                Ok(Output::Posted(format!("Created request. {url}")))
            }
            Query::Approve(id, head) => {
                self.check(&id, &head)?;
                let (path, data) = match p {
                    GitHub => (
                        format!("/pulls/{id}/reviews"),
                        json!({"event":"APPROVE","commit_id":head}),
                    ),
                    GitLab => (format!("/merge_requests/{id}/approve"), json!({"sha":head})),
                    Bitbucket => (format!("/pullrequests/{id}/approve"), json!({})),
                    CircleCI => unreachable!(),
                };
                self.post(&path, data)?;
                Ok(Output::Posted(format!("Approved #{id}.")))
            }
            Query::Comment(d) => {
                if d.key != self.account.key() {
                    return Err("Draft belongs to another account or project.".into());
                }
                let item = self.check(&d.id, &d.head)?;
                let id = &d.id;
                let (path, data) = match p {
                    GitHub => (
                        format!("/pulls/{id}/comments"),
                        json!({"body":d.body,"commit_id":d.head,"path":d.file,"line":d.line,"side":"RIGHT"}),
                    ),
                    GitLab => (
                        format!("/merge_requests/{id}/discussions"),
                        json!({"body":d.body,"position":{"position_type":"text","base_sha":item["diff_refs"]["base_sha"],"start_sha":item["diff_refs"]["start_sha"],"head_sha":d.head,"old_path":d.old,"new_path":d.file,"new_line":d.line}}),
                    ),
                    Bitbucket => (
                        format!("/pullrequests/{id}/comments"),
                        json!({"content":{"raw":d.body},"inline":{"path":d.file,"to":d.line}}),
                    ),
                    CircleCI => unreachable!(),
                };
                self.post(&path, data)?;
                Ok(Output::Posted(format!("Posted comment on #{id}.")))
            }
            other => self.ci(other),
        }
    }
}

fn array<'a>(v: &'a V, key: &str) -> Result<&'a Vec<V>, String> {
    v.pointer(key)
        .and_then(V::as_array)
        .ok_or_else(|| "Unexpected provider response. Refresh to retry.".into())
}

impl Api<'_> {
    fn ci(&self, q: Query) -> Result<Output, String> {
        let p = self.account.provider;
        let repo = &self.account.repo;
        let (path, key, parent) = match q {
            Query::Pipelines => match p {
                GitHub => (
                    "/actions/runs?per_page=30".into(),
                    "/workflow_runs",
                    String::new(),
                ),
                GitLab => ("/pipelines?per_page=30".into(), "", String::new()),
                Bitbucket => (
                    "/pipelines/?sort=-created_on&pagelen=30".into(),
                    "/values",
                    String::new(),
                ),
                CircleCI => (
                    format!("/v2/project/{repo}/pipeline"),
                    "/items",
                    String::new(),
                ),
            },
            Query::Workflows(id) => (
                format!("/v2/pipeline/{}/workflow", segment(&id)),
                "/items",
                id,
            ),
            Query::Jobs(id) => {
                let safe = segment(&id);
                match p {
                    GitHub => (
                        format!("/actions/runs/{safe}/jobs?per_page=100"),
                        "/jobs",
                        id,
                    ),
                    GitLab => (format!("/pipelines/{safe}/jobs?per_page=100"), "", id),
                    Bitbucket => (
                        format!("/pipelines/{safe}/steps/?pagelen=100"),
                        "/values",
                        id,
                    ),
                    CircleCI => (format!("/v2/workflow/{safe}/job"), "/items", id),
                }
            }
            Query::Log(row, step, stderr) => {
                let id = segment(&row.id);
                let path = match p {
                    GitHub => format!("/actions/jobs/{id}/logs"),
                    GitLab => format!("/jobs/{id}/trace"),
                    Bitbucket => format!("/pipelines/{}/steps/{id}/log", segment(&row.parent)),
                    CircleCI => format!(
                        "/v3/jobs/{id}/{}?filter%5Bstep_num%5D={step}",
                        if stderr { "stderr" } else { "stdout" }
                    ),
                };
                let log = self.request(&path, None, false)?;
                return Ok(Output::Log(if log.is_empty() {
                    "No output. For CircleCI select a different step or stream.".into()
                } else {
                    log
                }));
            }
            Query::Retry(row) => {
                let id = segment(&row.id);
                let (path, data) = match p {
                    GitHub => (format!("/actions/jobs/{id}/rerun"), json!({})),
                    GitLab => (format!("/jobs/{id}/retry"), json!({})),
                    Bitbucket => {
                        let pipeline = self.get(&format!("/pipelines/{}", segment(&row.parent)))?;
                        let rev = field(&pipeline, "/target/commit/hash");
                        if rev.is_empty() {
                            return Err("Cannot determine the original pipeline revision.".into());
                        }
                        (
                            "/pipelines/".into(),
                            json!({"target":{"type":"pipeline_commit_target","commit":{"type":"commit","hash":rev}}}),
                        )
                    }
                    CircleCI => (
                        format!("/v2/workflow/{}/rerun", segment(&row.parent)),
                        json!({"from_failed":true}),
                    ),
                };
                self.post(&path, data)?;
                return Ok(Output::Posted(
                    "Rerun requested. Refresh to see the new status.".into(),
                ));
            }
            _ => return Err("Unsupported action.".into()),
        };
        let response = self.get(&path)?;
        Ok(Output::List(
            array(&response, key)?
                .iter()
                .take(100)
                .map(|v| ci_row(p, v, &parent))
                .collect(),
        ))
    }
}

fn first(v: &V, keys: &[&str]) -> String {
    keys.iter()
        .map(|k| field(v, k))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}
fn ci_row(p: Provider, v: &V, parent: &str) -> Row {
    let id = field(v, if p == Bitbucket { "/uuid" } else { "/id" });
    let name = first(
        v,
        &[
            "/name",
            "/display_title",
            "/ref",
            "/target/ref_name",
            "/vcs/branch",
            "/number",
        ],
    );
    let status = first(
        v,
        &[
            "/conclusion",
            "/status",
            "/state/result/name",
            "/state/name",
            "/state",
        ],
    );
    let revision = first(
        v,
        &["/head_sha", "/sha", "/target/commit/hash", "/vcs/revision"],
    );
    let failed = matches!(
        status.to_ascii_lowercase().as_str(),
        "failure" | "failed" | "errored" | "error" | "timed_out" | "infrastructure_fail"
    );
    Row {
        id,
        label: format!("{status} · {name}"),
        parent: parent.into(),
        failed,
        revision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pipeline_rows_and_review_anchors() {
        for (p, v) in [
            (GitHub, json!({"id":8,"conclusion":"failure"})),
            (GitLab, json!({"id":8,"status":"failed"})),
            (
                Bitbucket,
                json!({"uuid":"{id}","state":{"result":{"name":"FAILED"}}}),
            ),
            (CircleCI, json!({"id":"job","status":"failed"})),
        ] {
            assert!(ci_row(p, &v, "workflow").failed);
            assert!(p.validate("../repo").is_err());
        }
        let diff = lines("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -8,2 +9,2 @@\n same\n-old\n+new")
            .unwrap();
        assert_eq!(diff.last().unwrap().anchor.as_ref().unwrap().2, 10);
        assert!(CircleCI.validate("gh/org/repo").is_ok());
    }
}

#[test]
fn circleci_drills_through_workflows_reads_step_output_and_retries_failed_jobs() {
    let account = Account {
        provider: CircleCI,
        repo: "gh/org/app".into(),
        alias: String::new(),
    };
    let mock = |url: &str, data: Option<V>, _: bool| {
        let path = url.strip_prefix("https://circleci.com/api").unwrap();
        Ok(match path {
            "/v2/project/gh/org/app/pipeline" => {
                json!({"items":[{"id":"p","state":"created","vcs":{"branch":"main"}}]}).to_string()
            }
            "/v2/pipeline/p/workflow" => {
                json!({"items":[{"id":"w","name":"build","status":"failed"}]}).to_string()
            }
            "/v2/workflow/w/job" => {
                json!({"items":[{"id":"j","name":"unit","status":"failed"}]}).to_string()
            }
            "/v3/jobs/j/stderr?filter%5Bstep_num%5D=2" => "error text".into(),
            "/v2/workflow/w/rerun" => {
                assert_eq!(data, Some(json!({"from_failed":true})));
                String::new()
            }
            _ => panic!("Unexpected path {path}"),
        })
    };
    let api = Api {
        account: &account,
        cancel: &AtomicBool::new(false),
        root: Path::new("."),
        mock: Some(&mock),
    };
    let row = |q| {
        let Output::List(mut list) = api.run(q).unwrap() else {
            panic!()
        };
        list.remove(0)
    };
    let pipeline = row(Query::Pipelines);
    let workflow = row(Query::Workflows(pipeline.id));
    let job = row(Query::Jobs(workflow.id));
    assert!(job.failed);
    assert!(
        matches!(api.run(Query::Log(job.clone(),2,true)),Ok(Output::Log(text)) if text=="error text")
    );
    assert!(matches!(api.run(Query::Retry(job)), Ok(Output::Posted(_))));
}

#[test]
fn review_writes_reject_stale_heads_for_all_hosts() {
    for provider in [GitHub, GitLab, Bitbucket] {
        let account = Account {
            provider,
            repo: "org/app".into(),
            alias: String::new(),
        };
        let mock = move |_: &str, data: Option<V>, _: bool| {
            if let Some(data) = data {
                let line = match provider {
                    GitHub => &data["line"],
                    GitLab => &data["position"]["new_line"],
                    Bitbucket => &data["inline"]["to"],
                    _ => unreachable!(),
                };
                assert_eq!(line, 3);
                return Ok("{}".into());
            }
            Ok(json!({"head":{"sha":"abc"},"sha":"abc","source":{"commit":{"hash":"abc"}},"diff_refs":{"base_sha":"old","start_sha":"start"}}).to_string())
        };
        let api = Api {
            account: &account,
            cancel: &AtomicBool::new(false),
            root: Path::new("."),
            mock: Some(&mock),
        };
        assert!(
            api.run(Query::Approve("42".into(), "previous".into()))
                .is_err()
        );
        let draft = Draft {
            key: account.key(),
            head: "abc".into(),
            id: "42".into(),
            file: "src/file".into(),
            old: "src/file".into(),
            line: 3,
            body: "review".into(),
        };
        assert!(matches!(
            api.run(Query::Comment(draft)),
            Ok(Output::Posted(_))
        ));
    }
}
