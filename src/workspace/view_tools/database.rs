use super::jobs::{capture, command};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const SCHEMA_SQL: &str = "SELECT type, name, tbl_name, coalesce(sql, '') AS sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name LIMIT 2001;";
const QUERY_LIMIT: u64 = 512 * 1024;
const SNAPSHOT_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Schema {
    pub(super) objects: BTreeMap<(String, String), Object>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct Object {
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) name: String,
    tbl_name: String,
    pub(super) sql: String,
}

pub(super) struct Change {
    pub(super) before: Option<Object>,
    pub(super) after: Option<Object>,
}

pub(super) fn resolve(root: &Path, input: &str) -> Result<PathBuf, String> {
    let path = Path::new(input.trim());
    if path.as_os_str().is_empty() {
        return Err("Enter a SQLite database path.".into());
    }
    let path = root
        .join(path)
        .canonicalize()
        .map_err(|error| format!("Couldn’t open the database. {error}"))?;
    if !path.starts_with(root) || !path.is_file() {
        return Err("Choose an existing database file inside the project.".into());
    }
    Ok(path)
}

pub(super) fn schema(root: &Path, path: &Path, canceled: &AtomicBool) -> Result<Schema, String> {
    let mut invocation = sqlite(root, path, "-json")?;
    let bytes = capture(
        &mut invocation,
        SCHEMA_SQL.as_bytes(),
        QUERY_LIMIT,
        canceled,
    )
    .map_err(|error| format!("Couldn’t read the SQLite schema. {error}"))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Schema::default());
    }
    let rows = serde_json::from_slice::<Vec<Object>>(&bytes)
        .map_err(|error| format!("SQLite returned invalid schema data. {error}"))?;
    if rows.len() > 2000 {
        return Err("The schema has more than 2,000 objects.".into());
    }
    Ok(Schema {
        objects: rows
            .into_iter()
            .map(|object| ((object.kind.clone(), object.name.clone()), object))
            .collect(),
    })
}

pub(super) fn query(
    root: &Path,
    path: &Path,
    query: &str,
    canceled: &AtomicBool,
) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() || query.len() > 32 * 1024 {
        return Err("Enter a SQL query of up to 32 KiB.".into());
    }
    // A fixed query-only connection plus SQLite safe mode also covers SQL directives
    // and functions that can access files outside the selected database.
    let mut invocation = sqlite(root, path, "-table")?;
    let input = format!("PRAGMA query_only=ON;\n{query}\n");
    let bytes = capture(&mut invocation, input.as_bytes(), QUERY_LIMIT, canceled)
        .map_err(|error| format!("SQLite query failed. {error}"))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok("Query returned no rows.".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn sqlite(root: &Path, path: &Path, format: &str) -> Result<std::process::Command, String> {
    if !path.is_absolute() || !path.is_file() {
        return Err("Choose an existing SQLite file.".into());
    }
    let mut invocation = command(root, "sqlite3");
    invocation.args(["-safe", "-readonly", "-batch", "-bail", format]);
    #[cfg(unix)]
    invocation.args(["-init", "/dev/null"]);
    #[cfg(windows)]
    invocation.args(["-init", "NUL"]);
    invocation.arg(path);
    Ok(invocation)
}

pub(super) fn head_schema(
    root: &Path,
    path: &Path,
    canceled: &AtomicBool,
) -> Result<Schema, String> {
    let relative = path.strip_prefix(root).map_err(|error| error.to_string())?;
    let relative = relative
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or("The database path is not representable in Git.")?
        .join("/");
    let mut git = command(root, "git");
    git.args(["--no-pager", "show", &format!("HEAD:./{relative}")]);
    let bytes = capture(&mut git, &[], SNAPSHOT_LIMIT, canceled).map_err(|_| {
        "Couldn’t read this database from Git HEAD. Select a saved database to compare instead."
            .to_owned()
    })?;
    let mut snapshot = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    snapshot
        .write_all(&bytes)
        .map_err(|error| error.to_string())?;
    // Canonicalize the temporary directory without making it part of the project.
    let temporary_path = snapshot
        .path()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    schema(root, &temporary_path, canceled)
}

pub(super) fn differences(before: &Schema, after: &Schema) -> Vec<Change> {
    let mut changes = Vec::new();
    for (key, previous) in &before.objects {
        let current = after.objects.get(key);
        if current != Some(previous) {
            changes.push(Change {
                before: Some(previous.clone()),
                after: current.cloned(),
            });
        }
    }
    for (key, current) in &after.objects {
        if !before.objects.contains_key(key) {
            changes.push(Change {
                before: None,
                after: Some(current.clone()),
            });
        }
    }
    changes
}

pub(super) fn table_query(name: &str) -> String {
    format!("SELECT * FROM \"{}\" LIMIT 100;", name.replace('"', "\"\""))
}

pub(super) fn default_path(root: &Path, active: Option<&Path>) -> String {
    active
        .and_then(|path| path.strip_prefix(root).ok())
        .filter(|path| {
            path.extension().is_some_and(|ext| {
                matches!(ext.to_str(), Some("db" | "db3" | "sqlite" | "sqlite3"))
            })
        })
        .map_or_else(String::new, |path| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn database_identifiers_are_quoted_as_one_name() {
        assert_eq!(table_query("a\"b"), "SELECT * FROM \"a\"\"b\" LIMIT 100;");
    }

    #[test]
    #[ignore = "requires sqlite3 with safe mode"]
    fn browses_and_compares_a_real_database_without_mutating_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("example.sqlite");
        assert!(
            Command::new("sqlite3")
                .arg(&path)
                .arg("CREATE TABLE inventory(id INTEGER); INSERT INTO inventory VALUES (7);")
                .status()?
                .success()
        );
        let cancel = AtomicBool::new(false);
        let original = schema(&root, &path, &cancel)?;
        assert!(query(&root, &path, "SELECT id FROM inventory;", &cancel)?.contains('7'));
        assert!(query(&root, &path, "DROP TABLE inventory;", &cancel).is_err());
        assert_eq!(schema(&root, &path, &cancel)?, original);
        assert!(
            Command::new("sqlite3")
                .arg(&path)
                .arg("ALTER TABLE inventory ADD quantity INTEGER;")
                .status()?
                .success()
        );
        let changes = differences(&original, &schema(&root, &path, &cancel)?);
        assert_eq!(changes.len(), 1);
        assert!(changes[0].after.as_ref().unwrap().sql.contains("quantity"));
        Ok(())
    }

    #[test]
    #[ignore = "requires Git and sqlite3 with safe mode"]
    fn compares_a_committed_database_with_the_working_schema()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().canonicalize()?;
        let path = root.join("tracked.sqlite");
        let run_git = |args: &[&str]| -> std::io::Result<()> {
            let output = Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Sill",
                    "-c",
                    "user.email=sill@example.invalid",
                ])
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(())
        };
        run_git(&["init", "-q"])?;
        assert!(
            Command::new("sqlite3")
                .arg(&path)
                .arg("CREATE TABLE before(id INTEGER);")
                .status()?
                .success()
        );
        run_git(&["add", "tracked.sqlite"])?;
        run_git(&["commit", "-qm", "Save initial database"])?;
        assert!(
            Command::new("sqlite3")
                .arg(&path)
                .arg("CREATE TABLE after(name TEXT);")
                .status()?
                .success()
        );
        let cancel = AtomicBool::new(false);
        let baseline = head_schema(&root, &path, &cancel)?;
        let changes = differences(&baseline, &schema(&root, &path, &cancel)?);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].after.as_ref().unwrap().name, "after");
        Ok(())
    }

    #[test]
    fn refuses_database_paths_outside_the_workspace() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("project");
        fs::create_dir(&root)?;
        File::create(directory.path().join("outside.sqlite"))?;
        assert!(resolve(&root.canonicalize()?, "../outside.sqlite").is_err());
        Ok(())
    }

    use std::fs::{self, File};
}
