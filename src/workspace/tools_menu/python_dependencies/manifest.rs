use crate::editor::read_source_text;
use pep508_rs::{
    PackageName, Requirement, VersionOrUrl,
    pep440_rs::{Operator, Version, VersionSpecifiers, release_specifiers_to_ranges},
};
use regex::Regex;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use toml::{Spanned, Table, Value};

use super::super::run_filter;

type Requirements = Vec<Spanned<Value>>;
type ReleaseResults = BTreeMap<PackageName, Result<Vec<Release>, String>>;
const MAX_REQUIREMENTS: usize = 512;
const MAX_RESPONSE: u64 = 16 * 1024 * 1024;
static SPECIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(===|==|>=|<=|~=|!=|>|<)\s*([^,\s()]+)").expect("valid specifier pattern")
});

pub(super) struct Source {
    pub path: PathBuf,
    pub buffer: Option<String>,
}

pub(super) struct Report {
    pub path: PathBuf,
    pub text: String,
    pub rows: Vec<Row>,
    pub legacy_poetry: bool,
}

pub(super) struct Row {
    pub group: String,
    pub requirement: String,
    pub status: String,
    pub detail: Option<String>,
    pub update: Option<Update>,
}

pub(super) struct Update {
    pub requirement: String,
    pub selected: bool,
    literal: String,
    span: Range<usize>,
}

struct Entry {
    group: String,
    requirement: String,
    package: Result<Requirement, String>,
    span: Range<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Manifest {
    project: Project,
    dependency_groups: BTreeMap<String, Requirements>,
    build_system: BuildSystem,
    tool: Tools,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Project {
    name: Option<PackageName>,
    requires_python: Option<VersionSpecifiers>,
    dependencies: Requirements,
    optional_dependencies: BTreeMap<String, Requirements>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct BuildSystem {
    requires: Requirements,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tools {
    uv: Uv,
    poetry: Table,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Uv {
    dev_dependencies: Requirements,
    sources: Table,
    index: Vec<Table>,
    index_url: Option<String>,
    extra_index_url: Option<Value>,
    find_links: Option<Value>,
    no_index: bool,
}

#[derive(Default)]
struct Sources {
    packages: BTreeSet<PackageName>,
    custom_index: bool,
}

struct Release {
    version: Version,
    requires_python: BTreeSet<Option<String>>,
}

#[derive(Deserialize)]
struct PyPiProject {
    releases: BTreeMap<String, Vec<ReleaseFile>>,
}

#[derive(Deserialize)]
struct ReleaseFile {
    yanked: bool,
    requires_python: Option<String>,
}

impl Source {
    fn read(self) -> io::Result<Option<(PathBuf, String)>> {
        let path = self.path;
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
            Ok(metadata) if metadata.is_file() && path.canonicalize()? == path => {
                let text = self.buffer.map_or_else(|| read_source_text(&path), Ok)?;
                Ok(Some((path, text)))
            }
            Ok(_) => Err(io::Error::other(format!(
                "Choose a regular manifest inside the project. {}",
                path.display()
            ))),
        }
    }
}

impl Sources {
    fn include(&mut self, tool: &Tools) {
        self.include_uv(&tool.uv);
        if let Some(dependencies) = tool.poetry.get("dependencies").and_then(Value::as_table) {
            self.packages
                .extend(dependencies.iter().filter_map(|(name, spec)| {
                    ["source", "git", "url", "path"]
                        .iter()
                        .any(|key| spec.get(*key).is_some())
                        .then(|| name.parse().ok())
                        .flatten()
                }));
        }
        self.custom_index |= tool
            .poetry
            .get("source")
            .and_then(Value::as_array)
            .is_some_and(|sources| {
                sources.iter().any(|source| {
                    source.get("priority").and_then(Value::as_str) != Some("explicit")
                })
            });
    }

    fn include_uv(&mut self, uv: &Uv) {
        self.packages
            .extend(uv.sources.keys().filter_map(|name| name.parse().ok()));
        self.custom_index |= uv
            .index
            .iter()
            .any(|index| index.get("explicit").and_then(Value::as_bool) != Some(true))
            || uv.index_url.is_some()
            || uv.extra_index_url.is_some()
            || uv.find_links.is_some()
            || uv.no_index;
    }
}

impl Manifest {
    fn entries(self, sources: &Sources) -> Result<Vec<Entry>, String> {
        let project_name = self.project.name.as_ref();
        let groups = [
            ("Project", self.project.dependencies),
            ("Build", self.build_system.requires),
            ("uv dev", self.tool.uv.dev_dependencies),
        ]
        .into_iter()
        .map(|(name, requirements)| (name.to_owned(), requirements))
        .chain(
            self.project
                .optional_dependencies
                .into_iter()
                .map(|(name, requirements)| (format!("Extra · {name}"), requirements)),
        )
        .chain(
            self.dependency_groups
                .into_iter()
                .map(|(name, requirements)| (format!("Group · {name}"), requirements)),
        );

        let mut entries = Vec::new();
        for (group, requirements) in groups {
            for requirement in requirements {
                let span = requirement.span();
                let value = requirement.into_inner();
                if group.starts_with("Group · ") && value.get("include-group").is_some() {
                    continue;
                }
                if entries.len() == MAX_REQUIREMENTS {
                    return Err(format!(
                        "This manifest exceeds {MAX_REQUIREMENTS} dependency declarations."
                    ));
                }
                let (requirement, package) = match value {
                    Value::String(requirement) => {
                        let package = requirement
                            .parse::<Requirement>()
                            .map_err(|_| "Invalid Python requirement.".to_owned())
                            .and_then(|package| {
                                let reason = match &package.version_or_url {
                                    Some(VersionOrUrl::Url(_)) => Some("Direct reference"),
                                    _ if Some(&package.name) == project_name => {
                                        Some("Reference to this project")
                                    }
                                    _ if sources.packages.contains(&package.name) => {
                                        Some("Project-defined package source")
                                    }
                                    _ if sources.custom_index => {
                                        Some("Project uses a custom package index")
                                    }
                                    _ => None,
                                };
                                reason.map_or(Ok(package), |reason| Err(reason.into()))
                            });
                        (requirement, package)
                    }
                    other => (
                        other.to_string(),
                        Err("Expected a dependency string.".into()),
                    ),
                };
                entries.push(Entry {
                    group: group.clone(),
                    requirement,
                    package,
                    span,
                });
            }
        }
        Ok(entries)
    }
}

pub(super) fn check(sources: Vec<Source>, cancelled: &AtomicBool) -> Result<Report, String> {
    check_with(sources, cancelled, lookup_releases)
}

fn check_with(
    candidates: Vec<Source>,
    cancelled: &AtomicBool,
    lookup: impl Fn(&Path, &PackageName, &AtomicBool) -> Result<Vec<Release>, String> + Sync,
) -> Result<Report, String> {
    let mut manifests = candidates
        .into_iter()
        .filter_map(|source| source.read().transpose());
    let (path, text) = manifests
        .next()
        .transpose()
        .map_err(|error| error.to_string())?
        .ok_or("No pyproject.toml found. Open a file in the Python project and check again.")?;
    let manifest: Manifest = toml::from_str(&text)
        .map_err(|error| format!("Fix pyproject.toml and check again. {error}"))?;
    let legacy_poetry = ["dependencies", "dev-dependencies", "group"]
        .iter()
        .any(|key| manifest.tool.poetry.contains_key(*key));

    let mut sources = Sources::default();
    sources.include(&manifest.tool);
    for candidate in manifests {
        let (_, text) = candidate.map_err(|error| error.to_string())?;
        let parent: Manifest = toml::from_str(&text)
            .map_err(|error| format!("Fix the parent pyproject.toml and check again. {error}"))?;
        sources.include(&parent.tool);
    }
    let folder = path.parent().expect("manifest has a parent");
    let requires_python = manifest.project.requires_python.clone();
    let entries = manifest.entries(&sources)?;
    let names = entries
        .iter()
        .filter_map(|entry| entry.package.as_ref().ok())
        .map(|package| &package.name)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut releases = ReleaseResults::new();
    let deadline = Instant::now() + Duration::from_secs(90);
    std::thread::scope(|scope| {
        let jobs = names
            .chunks(names.len().div_ceil(4).max(1))
            .map(|batch| {
                let lookup = &lookup;
                scope.spawn(move || {
                    batch
                        .iter()
                        .take_while(|_| !cancelled.load(Ordering::Relaxed))
                        .map(|name| {
                            let result = if Instant::now() >= deadline {
                                Err("Dependency check timed out. Check again to retry.".into())
                            } else {
                                lookup(folder, name, cancelled)
                            };
                            ((*name).clone(), result)
                        })
                        .collect::<ReleaseResults>()
                })
            })
            .collect::<Vec<_>>();
        for job in jobs {
            releases.extend(
                job.join()
                    .map_err(|_| "A package lookup stopped unexpectedly.")?,
            );
        }
        Ok::<(), &str>(())
    })?;

    if cancelled.load(Ordering::Relaxed) {
        return Err("Dependency check stopped.".into());
    }
    let rows = entries
        .into_iter()
        .map(|entry| entry.review(&text, &releases, requires_python.as_ref()))
        .collect();
    Ok(Report {
        path,
        text,
        rows,
        legacy_poetry,
    })
}

fn lookup_releases(
    folder: &Path,
    name: &PackageName,
    cancelled: &AtomicBool,
) -> Result<Vec<Release>, String> {
    let url = format!("https://pypi.org/pypi/{name}/json");
    let max_size = MAX_RESPONSE.to_string();
    let output = run_filter(
        folder,
        "curl",
        &[
            "--disable",
            "--silent",
            "--show-error",
            "--compressed",
            "--proto",
            "=https",
            "--connect-timeout",
            "4",
            "--max-time",
            "8",
            "--max-filesize",
            &max_size,
            "--write-out",
            "\n%{http_code}",
            "--",
            &url,
        ],
        b"",
        MAX_RESPONSE + 4,
        Duration::from_secs(10),
        cancelled,
    )
    .map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            "Install curl and check again.".into()
        } else {
            format!("Couldn’t reach PyPI. {error}")
        }
    })?;
    let (body, status) = output
        .split_last_chunk::<4>()
        .ok_or("Invalid PyPI response.")?;
    match status {
        b"\n200" => parse_releases(body),
        b"\n404" => Err("Package was not found on PyPI.".into()),
        _ => Err(format!(
            "PyPI returned HTTP {}.",
            String::from_utf8_lossy(&status[1..])
        )),
    }
}

fn parse_releases(body: &[u8]) -> Result<Vec<Release>, String> {
    let data: PyPiProject =
        serde_json::from_slice(body).map_err(|_| "Invalid PyPI release data.")?;
    let mut releases = Vec::new();
    for (version, files) in data.releases {
        let Ok(version) = version.parse::<Version>() else {
            continue;
        };
        if !version.is_stable() || version.is_local() {
            continue;
        }
        let requires_python: BTreeSet<_> = files
            .into_iter()
            .filter(|file| !file.yanked)
            .map(|file| file.requires_python)
            .collect();
        if !requires_python.is_empty() {
            releases.push(Release {
                version,
                requires_python,
            });
        }
    }
    releases.sort_by(|left, right| right.version.cmp(&left.version));
    Ok(releases)
}

impl Entry {
    fn review(
        self,
        text: &str,
        results: &ReleaseResults,
        project_python: Option<&VersionSpecifiers>,
    ) -> Row {
        let mut row = Row {
            group: self.group,
            requirement: self.requirement,
            status: String::new(),
            detail: None,
            update: None,
        };
        let package = match self.package {
            Ok(package) => package,
            Err(reason) => {
                row.status = reason;
                return row;
            }
        };
        let releases = match &results[&package.name] {
            Ok(releases) => releases,
            Err(error) => {
                row.status = error.clone();
                return row;
            }
        };
        let Some(latest) = releases.first() else {
            row.status = "No stable, non-yanked PyPI release.".into();
            return row;
        };
        row.status = format!("Latest stable on PyPI {}", latest.version);
        let python_note = if latest.supports(project_python) {
            latest.python_note()
        } else {
            Some(join_notes(
                latest.python_note(),
                "This release falls outside the project’s Python range.",
            ))
        };
        let specs = match &package.version_or_url {
            Some(VersionOrUrl::VersionSpecifier(specs)) => specs,
            _ => {
                row.detail = Some(join_notes(
                    python_note,
                    "This dependency has no version constraint.",
                ));
                return row;
            }
        };
        let matches_latest = specs.contains(&latest.version);
        let verdict = if matches_latest {
            "Your requirement already accepts this version.".to_owned()
        } else {
            releases
                .iter()
                .find(|release| specs.contains(&release.version))
                .map_or_else(
                    || "No stable PyPI release matches this requirement.".into(),
                    |release| {
                        format!(
                            "Latest matching your current constraint is {}.",
                            release.version
                        )
                    },
                )
        };
        row.detail = Some(join_notes(python_note, &verdict));
        if let Some((range, release)) =
            proposed_version(&row.requirement, specs, releases, project_python)
        {
            if release.version != latest.version
                && let Some(note) = release.python_note()
            {
                row.detail = row
                    .detail
                    .map(|detail| format!("{detail} Version {}. {note}", release.version));
            }
            let version = release.version.to_string();
            let mut requirement = row.requirement.clone();
            requirement.replace_range(range.clone(), &version);
            let literal = edited_literal(
                &text[self.span.clone()],
                &row.requirement,
                range,
                &version,
                &requirement,
            );
            row.update = Some(Update {
                requirement,
                selected: false,
                literal,
                span: self.span,
            });
        }
        row
    }
}

impl Release {
    fn supports(&self, project_python: Option<&VersionSpecifiers>) -> bool {
        project_python.is_none_or(|project| {
            let project = release_specifiers_to_ranges(project.clone());
            self.requires_python.iter().any(|python| {
                let specifiers = python.as_deref().and_then(|python| python.parse().ok());
                specifiers.is_none_or(|specifiers| {
                    !project
                        .intersection(&release_specifiers_to_ranges(specifiers))
                        .is_empty()
                })
            })
        })
    }

    fn python_note(&self) -> Option<String> {
        if self.requires_python.len() > 1 {
            Some("Python requirements vary by distribution file.".into())
        } else {
            self.requires_python
                .first()?
                .as_ref()
                .map(|spec| format!("Requires Python {spec}."))
        }
    }
}

fn join_notes(python_note: Option<String>, verdict: &str) -> String {
    python_note.map_or_else(|| verdict.to_owned(), |note| format!("{note} {verdict}"))
}

fn proposed_version<'a>(
    requirement: &str,
    specs: &VersionSpecifiers,
    releases: &'a [Release],
    project_python: Option<&VersionSpecifiers>,
) -> Option<(Range<usize>, &'a Release)> {
    let editable = match &specs[..] {
        [spec]
            if matches!(
                spec.operator(),
                Operator::Equal | Operator::GreaterThanEqual | Operator::TildeEqual
            ) =>
        {
            spec
        }
        _ => {
            let mut lower_bounds = specs
                .iter()
                .filter(|spec| *spec.operator() == Operator::GreaterThanEqual);
            let bound = lower_bounds.next()?;
            if lower_bounds.next().is_some() {
                return None;
            }
            bound
        }
    };
    if editable.version().is_local() {
        return None;
    }
    let release = releases.iter().find(|release| {
        let version = &release.version;
        version > editable.version()
            && specs.iter().all(|spec| {
                if spec != editable {
                    return spec.contains(version);
                }
                *spec.operator() != Operator::TildeEqual
                    || (spec.contains(version)
                        && spec.version().release().len() == version.release().len())
            })
            && release.supports(project_python)
    })?;
    let before_marker = requirement.split(';').next()?;
    let range = SPECIFIER
        .captures_iter(before_marker)
        .find_map(|captures| {
            let token = captures.get(2)?;
            let operator = captures.get(1)?.as_str().parse::<Operator>().ok()?;
            let version = token.as_str().parse::<Version>().ok()?;
            (operator == *editable.operator() && &version == editable.version())
                .then(|| token.range())
        })?;
    Some((range, release))
}

fn edited_literal(
    literal: &str,
    original: &str,
    range: Range<usize>,
    version: &str,
    requirement: &str,
) -> String {
    // When the source contains escapes, verify the token offset against the decoded value.
    let quotes = if literal.starts_with("\"\"\"") || literal.starts_with("'''") {
        3
    } else {
        1
    };
    let prefix = &original[..range.start];
    if literal.get(quotes..quotes + prefix.len()) == Some(prefix)
        && literal.get(quotes + range.start..quotes + range.end) == original.get(range.clone())
    {
        let mut literal = literal.to_owned();
        literal.replace_range(quotes + range.start..quotes + range.end, version);
        literal
    } else {
        Value::String(requirement.to_owned()).to_string()
    }
}

impl Report {
    pub(super) fn updated_text(&self) -> String {
        let mut text = self.text.clone();
        let mut selected = self
            .rows
            .iter()
            .filter_map(|row| row.update.as_ref())
            .filter(|update| update.selected)
            .collect::<Vec<_>>();
        selected.sort_by_key(|update| std::cmp::Reverse(update.span.start));
        for update in selected {
            text.replace_range(update.span.clone(), &update.literal);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project::Project, workspace::Workspace};
    use std::sync::Mutex;

    const RELEASES: &[u8] = br#"{"releases":{
        "11.0rc1":[{"yanked":false}],
        "10.0":[{"yanked":true}],
        "3.0":[{"yanked":false,"requires_python":">=3.12"}],
        "2.9":[{"yanked":false}],
        "2.3":[{"yanked":true},{"yanked":false,"requires_python":">=3.8"}],
        "2.0":[{"yanked":false}],
        "1.1":[{"yanked":false}],
        "1.0":[{"yanked":false}]
    }}"#;

    #[test]
    fn reviews_and_edits_only_selected_requirement_literals() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("pyproject.toml");
        let text = r#"[project]
name = "sample"
requires-python = ">=3.9,<3.12"
dependencies = [
  'DEMO[security] == 1.0 ; python_version >= "3.9"', # retain this comment
  "demo>=1.0, <2",
  "demo==1.*",
  "demo",
  "local @ https://example.test/local.whl",
  "my_private",
]

[project.optional-dependencies]
all = ["sample[test]", "demo==2.0"]

[dependency-groups]
tests = [{include-group = "lint"}, "demo~=2.0"]
lint = ["demo<2"]

[build-system]
requires = ["demo>=1.0"]

[tool.uv]
dev-dependencies = ["demo (>=2.0, <2.9)"]

[tool.uv.sources]
my-private = { path = "../private" }
"#;
        fs::write(&path, text)?;
        let names = Mutex::new(Vec::new());
        let mut report = check_with(
            vec![Source {
                path: path.clone(),
                buffer: None,
            }],
            &AtomicBool::new(false),
            |_, name, _| {
                names.lock().unwrap().push(name.to_string());
                parse_releases(RELEASES)
            },
        )
        .unwrap();
        assert_eq!(*names.lock().unwrap(), ["demo"]);
        assert_eq!(report.rows.len(), 12);
        assert!(report.rows.iter().any(|row| row.group == "Build"));
        assert!(report.rows.iter().any(|row| row.group == "uv dev"));
        assert!(report.rows.iter().any(|row| row.group == "Extra · all"));
        assert!(report.rows.iter().any(|row| row.group == "Group · tests"));
        assert_eq!(report.rows[0].status, "Latest stable on PyPI 3.0");
        assert!(
            report.rows[0]
                .detail
                .as_ref()
                .unwrap()
                .contains("Requires Python >=3.12")
        );
        assert_eq!(report.rows[4].status, "Direct reference");
        assert_eq!(report.rows[5].status, "Project-defined package source");
        assert!(report.rows[2].update.is_none());
        assert!(report.rows[3].update.is_none());
        assert_eq!(report.updated_text(), text);
        report.rows[0].update.as_mut().unwrap().selected = true;
        report.rows[1].update.as_mut().unwrap().selected = true;
        let expected = text
            .replace("DEMO[security] == 1.0", "DEMO[security] == 2.9")
            .replace("demo>=1.0, <2", "demo>=1.1, <2");
        assert_eq!(report.updated_text(), expected);

        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.apply_dependency_updates(&report)?;
        assert_eq!(workspace.editor.active_document().unwrap().text, expected);
        assert_eq!(fs::read_to_string(&path)?, text);
        fs::write(&path, "# externally updated\n")?;
        assert!(workspace.editor.save_active().is_err());
        assert_eq!(workspace.editor.active_document().unwrap().text, expected);
        assert_eq!(fs::read_to_string(path)?, "# externally updated\n");
        Ok(())
    }

    #[test]
    fn nearest_manifest_uses_buffer_and_respects_parent_sources() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let member = root.join("member");
        fs::create_dir(&member)?;
        let path = member.join("pyproject.toml");
        let parent = root.join("pyproject.toml");
        fs::write(&path, "[project]\ndependencies = ['on-disk']\n")?;
        fs::write(
            &parent,
            "[tool.uv.sources]\nfoo_bar = { workspace = true }\n",
        )?;
        let buffer = "[project]\ndependencies = ['Foo.Bar>=1', 'broken ???']\n";
        let report = check_with(
            vec![
                Source {
                    path: path.clone(),
                    buffer: Some(buffer.into()),
                },
                Source {
                    path: parent,
                    buffer: None,
                },
            ],
            &AtomicBool::new(false),
            |_, _, _| panic!("unlisted sources must stay local"),
        )
        .unwrap();
        assert_eq!(report.path, path);
        assert_eq!(report.text, buffer);
        assert_eq!(report.rows[0].status, "Project-defined package source");
        assert_eq!(report.rows[1].status, "Invalid Python requirement.");
        Ok(())
    }

    #[test]
    #[ignore = "requires curl and access to public PyPI"]
    fn checks_and_applies_pypi_updates_from_the_tools_action() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("pyproject.toml");
        let contents = "[project]\nname = 'sill-test'\ndependencies = ['packaging==20.0']\n";
        fs::write(&path, contents)?;
        let mut workspace = Workspace::new(Project::open(&root)?);
        workspace.editor.open(&path)?;
        let ctx = eframe::egui::Context::default();
        workspace.run_tools_menu(super::super::super::Action::PythonDependencies, &ctx);
        assert!(workspace.tools_menu_open());
        let _ = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            workspace.tools_menu_ui(ctx)
        });

        let job = workspace.start_dependency_check(&ctx)?;
        let mut report = job
            .result
            .recv_timeout(Duration::from_secs(15))
            .unwrap()
            .unwrap();
        assert_eq!(report.rows.len(), 1);
        let row = &mut report.rows[0];
        let update = row
            .update
            .as_mut()
            .unwrap_or_else(|| panic!("{} {:?}", row.status, row.detail));
        update.selected = true;
        assert_ne!(update.requirement, "packaging==20.0");
        let expected = report.updated_text();
        let other_text = format!("{contents}\n# unsaved user edit\n");
        let revision = workspace.editor.active_document().unwrap().revision;
        workspace
            .editor
            .stage_formatted_text(&path, revision, other_text.clone())?;
        assert!(workspace.apply_dependency_updates(&report).is_err());
        assert_eq!(workspace.editor.active_document().unwrap().text, other_text);
        let revision = workspace.editor.active_document().unwrap().revision;
        workspace
            .editor
            .stage_formatted_text(&path, revision, contents.into())?;
        workspace.apply_dependency_updates(&report)?;
        workspace.editor.save_active()?;
        assert_eq!(fs::read_to_string(path)?, expected);
        Ok(())
    }
}
