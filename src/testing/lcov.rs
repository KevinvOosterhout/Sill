use super::{FileCoverage, MAX_REPORT_BYTES, project_file};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) fn read(path: &Path, root: &Path, cwd: &Path) -> io::Result<Option<Vec<FileCoverage>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut report = String::new();
    file.take(MAX_REPORT_BYTES + 1)
        .read_to_string(&mut report)?;
    if report.len() as u64 > MAX_REPORT_BYTES {
        return Err(io::Error::other("The LCOV report exceeds 32 MiB."));
    }

    let mut files = BTreeMap::<PathBuf, BTreeMap<usize, bool>>::new();
    let mut current = None;
    for line in report.lines() {
        if let Some(path) = line.strip_prefix("SF:") {
            current = project_file(root, cwd, Path::new(path));
        } else if line == "end_of_record" {
            current = None;
        } else if let Some(path) = &current
            && let Some(data) = line.strip_prefix("DA:")
        {
            let mut fields = data.split(',');
            if let (Some(line), Some(hits)) = (fields.next(), fields.next())
                && let (Ok(line), Ok(hits)) = (line.parse::<usize>(), hits.parse::<u64>())
                && line > 0
            {
                files
                    .entry(path.clone())
                    .or_default()
                    .entry(line)
                    .and_modify(|covered| *covered |= hits > 0)
                    .or_insert(hits > 0);
            }
        }
    }
    let files = files
        .into_iter()
        .map(|(path, lines)| {
            let (covered, missed) =
                lines
                    .into_iter()
                    .fold((Vec::new(), Vec::new()), |mut lines, (line, covered)| {
                        if covered {
                            lines.0.push(line);
                        } else {
                            lines.1.push(line);
                        }
                        lines
                    });
            FileCoverage {
                path,
                covered,
                missed,
            }
        })
        .collect();
    Ok(Some(files))
}
