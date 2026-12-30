use super::Environment;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 1024 * 1024;

pub(super) fn resolve(
    root: &Path,
    paths: &[PathBuf],
    explicit: &Environment,
) -> io::Result<Environment> {
    let mut environment = Environment::new();
    for path in paths {
        let path = root.join(path);
        let result = read(&path).and_then(|contents| parse(&contents, &mut environment));
        result.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "Could not load environment file {}. {error}",
                    path.display()
                ),
            )
        })?;
    }
    environment.extend(
        explicit
            .iter()
            .map(|(key, value)| (environment_key(key), value.clone())),
    );
    Ok(environment)
}

fn environment_key(key: &str) -> String {
    if cfg!(windows) {
        key.to_ascii_uppercase()
    } else {
        key.to_owned()
    }
}

pub(crate) fn prepend_python_path(
    environment: &mut Environment,
    directory: &Path,
    inherit_env: bool,
) -> io::Result<()> {
    let original = environment.get("PYTHONPATH").map(Into::into).or_else(|| {
        inherit_env
            .then(|| std::env::var_os("PYTHONPATH"))
            .flatten()
    });
    let paths = std::iter::once(directory.to_owned()).chain(
        original
            .iter()
            .filter(|value| !value.is_empty())
            .flat_map(std::env::split_paths),
    );
    let python_path = std::env::join_paths(paths)
        .map_err(io::Error::other)?
        .into_string()
        .map_err(|_| {
            io::Error::other("Structured Python test reporting needs a UTF-8 PYTHONPATH.")
        })?;
    environment.insert("PYTHONPATH".into(), python_path);
    Ok(())
}

fn read(path: &Path) -> io::Result<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Opening a FIFO must not make a run wait for a writer.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Choose a regular file."));
    }
    let mut contents = String::new();
    let bytes = file
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut contents)?;
    if bytes as u64 > MAX_FILE_BYTES {
        return Err(io::Error::other("Environment files can be up to 1 MiB."));
    }
    Ok(contents)
}

fn parse(contents: &str, environment: &mut Environment) -> io::Result<()> {
    let mut lines = contents.trim_start_matches('\u{feff}').lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map_or(line, str::trim_start);
        let Some((key, value)) = line.split_once('=') else {
            return Err(invalid(index, "Expected NAME=value."));
        };
        let key = key.trim();
        if !valid_key(key) {
            return Err(invalid(index, "Invalid variable name."));
        }
        let value = value.trim_start();
        let value = if value.starts_with(['\'', '"', '`']) {
            quoted(value, &mut lines).map_err(|detail| invalid(index, detail))?
        } else {
            value
                .split('#')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_owned()
        };
        if value.contains('\0') {
            return Err(invalid(index, "A value cannot contain a NUL character."));
        }
        environment.insert(environment_key(key), value);
    }
    Ok(())
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn quoted<'a>(
    value: &str,
    lines: &mut impl Iterator<Item = (usize, &'a str)>,
) -> Result<String, &'static str> {
    let mut result = String::new();
    let quote = value.chars().next().expect("quoted value");
    let mut line = &value[1..];
    loop {
        let mut chars = line.char_indices();
        while let Some((index, ch)) = chars.next() {
            if ch == quote {
                let trailing = line[index + 1..].trim_start();
                return if trailing.is_empty() || trailing.starts_with('#') {
                    Ok(result)
                } else {
                    Err("Unexpected text after the quoted value.")
                };
            }
            if ch == '\\'
                && quote == '"'
                && let Some((_, escaped)) = chars.next()
            {
                match escaped {
                    'n' => result.push('\n'),
                    'r' => result.push('\r'),
                    't' => result.push('\t'),
                    '"' | '\\' => result.push(escaped),
                    _ => {
                        result.push(ch);
                        result.push(escaped);
                    }
                }
            } else {
                result.push(ch);
            }
        }
        let Some((_, next)) = lines.next() else {
            return Err("Missing closing quote.");
        };
        result.push('\n');
        line = next;
    }
}

fn invalid(index: usize, detail: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Line {}. {detail}", index + 1),
    )
}
