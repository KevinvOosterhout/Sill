use super::{
    ResultState,
    settings::{self, NewProjectSettings, ProjectSettings, Stored},
};
use crate::{editor::check_source, project::Project, workspace::project_tools::files};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

const MAX_EXPORT_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn load_project(root: &Path) -> io::Result<ResultState> {
    let path = settings::project_path(root);
    let mut stored = settings::read::<ProjectSettings>(&path)?;
    stored.value.clean_paths(root);
    let attachments = stored
        .value
        .attached_folders
        .iter()
        .filter_map(|path| Project::open(path).ok())
        .filter(|project| project.root != root)
        .collect();
    Ok(ResultState::Loaded(stored, attachments))
}

pub(super) fn save_project(
    root: &Path,
    previous: Option<Vec<u8>>,
    value: ProjectSettings,
) -> io::Result<Stored<ProjectSettings>> {
    if root.canonicalize()? != root {
        return Err(io::Error::other("The project directory moved."));
    }
    Stored { value, previous }.save(&settings::project_path(root))
}

pub(super) fn create_project(
    path: &Path,
    existing: bool,
    use_defaults: bool,
) -> io::Result<ResultState> {
    let defaults = if use_defaults {
        Some(settings::read::<NewProjectSettings>(&settings::user_path()?)?.value)
    } else {
        None
    };
    let path = if existing {
        path.canonicalize()?
    } else {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Choose a parent directory."))?
            .canonicalize()?;
        let path = parent.join(
            path.file_name()
                .ok_or_else(|| io::Error::other("Enter a new project folder name."))?,
        );
        fs::create_dir(&path)?;
        path
    };
    let project = Project::open(&path)?;
    let result = if let Some(defaults) = defaults {
        apply_defaults(&project, defaults)
    } else {
        Ok(())
    };
    Ok(ResultState::Project(
        path,
        result.err().map(|error| {
            format!("Project opened, but its defaults could not be fully applied. {error}")
        }),
    ))
}

fn apply_defaults(project: &Project, defaults: NewProjectSettings) -> io::Result<()> {
    let path = settings::project_path(&project.root);
    if defaults.power_save || defaults.essential_highlighting {
        let prior = settings::read::<ProjectSettings>(&path)?;
        if prior.previous.is_none() {
            Stored {
                previous: None,
                value: ProjectSettings {
                    power_save: defaults.power_save,
                    essential_highlighting: defaults.essential_highlighting,
                    ..ProjectSettings::default()
                },
            }
            .save(&path)?;
        }
    }
    if !defaults.run_templates.is_empty() {
        project.install_run_templates(&defaults.run_templates)?;
    }
    Ok(())
}

pub(super) fn toggle_read_only(path: &Path) -> io::Result<ResultState> {
    if path.canonicalize()? != path || !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("The file location changed."));
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("Choose a regular file."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current = fs::symlink_metadata(path)?;
        if (metadata.dev(), metadata.ino()) != (current.dev(), current.ino()) {
            return Err(io::Error::other("The file location changed."));
        }
    }
    let mut permissions = metadata.permissions();
    let readonly = !permissions.readonly();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = permissions.mode();
        permissions.set_mode(if readonly {
            mode & !0o222
        } else {
            mode | 0o200
        });
    }
    #[cfg(not(unix))]
    permissions.set_readonly(readonly);
    file.set_permissions(permissions)?;
    Ok(ResultState::Message(if readonly {
        "File marked read-only".into()
    } else {
        "File is writable".into()
    }))
}

pub(super) fn export(
    sources: Vec<(PathBuf, String)>,
    path: Option<PathBuf>,
) -> io::Result<ResultState> {
    let printing = path.is_none();
    let html = html(&sources, printing)?;
    if let Some(path) = path {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Choose an output folder."))?
            .canonicalize()?;
        let path = parent.join(
            path.file_name()
                .ok_or_else(|| io::Error::other("Enter an output file name."))?,
        );
        let mut file = tempfile::NamedTempFile::new_in(&parent)?;
        file.write_all(html.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&path)?;
        Ok(ResultState::Message(format!(
            "Exported source to {}",
            path.display()
        )))
    } else {
        let mut file = tempfile::Builder::new()
            .prefix("Sill-print-")
            .suffix(".html")
            .tempfile()?;
        file.write_all(html.as_bytes())?;
        let path = file.into_temp_path();
        files::open_system(path.as_ref(), false)?;
        Ok(ResultState::Printed(path))
    }
}

fn html(sources: &[(PathBuf, String)], printing: bool) -> io::Result<String> {
    if sources.is_empty()
        || sources.iter().map(|(_, text)| text.len()).sum::<usize>() > MAX_EXPORT_BYTES
    {
        return Err(io::Error::other("Select up to 8 MiB of source to export."));
    }
    let mut output = String::from(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Sill source</title>\n\
         <style>body{margin:2rem;color:#111;background:white;font:16px system-ui}h1{font-size:1.2rem}\
         pre{font:0.9rem ui-monospace,monospace;white-space:pre-wrap;overflow-wrap:anywhere;tab-size:4}\
         @media print{body{margin:0}section+section{break-before:page}}</style>\n",
    );
    if printing {
        output.push_str("<script>addEventListener('load', () => window.print());</script>");
    }
    output.push_str("</head><body>");
    for (path, text) in sources {
        check_source(text.as_bytes())?;
        output.push_str("<section><h1>");
        escape(&mut output, &path.display().to_string());
        output.push_str("</h1><pre>");
        escape(&mut output, text);
        output.push_str("</pre></section>");
    }
    output.push_str("</body></html>");
    Ok(output)
}

fn escape(output: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            _ => output.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_export_never_runs_html_from_source() -> io::Result<()> {
        let output = html(
            &[(PathBuf::from("a&b.txt"), "</pre><script>1</script>".into())],
            false,
        )?;
        assert!(output.contains("a&amp;b.txt"));
        assert!(output.contains("&lt;/pre&gt;&lt;script&gt;1&lt;/script&gt;"));
        assert!(!output.contains("<script>"));
        Ok(())
    }
}
