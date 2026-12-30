use super::run_filter;
use crate::editor::MAX_FILE_BYTES;
use serde::Deserialize;
use serde_json::Value;
use std::{
    io,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use url::{Host, Url};

const MAX_RESPONSE: u64 = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 2_000;

#[derive(Clone)]
pub(super) struct Connection {
    pub name: String,
    base: Url,
    token: String,
}

impl Connection {
    pub(super) fn new(name: &str, address: &str, token: &str) -> Result<Self, String> {
        let name = name.trim();
        if name.is_empty() || name.len() > 128 || name.contains(char::is_control) {
            return Err("Enter a name for the Jupyter connection.".into());
        }
        let (base, pasted) = parse_address(address)?;
        let token = if token.is_empty() {
            pasted.unwrap_or_default()
        } else {
            token.to_owned()
        };
        if token.len() > 4096 || token.bytes().any(|byte| !byte.is_ascii_graphic()) {
            return Err("Enter a Jupyter token without spaces or control characters.".into());
        }
        if !token.is_empty() && base.scheme() == "http" && !loopback(&base) {
            return Err("Use HTTPS to send a token to a remote Jupyter server.".into());
        }
        Ok(Self {
            name: name.into(),
            base,
            token,
        })
    }

    pub(super) fn address(&self) -> &str {
        self.base.as_str()
    }

    pub(super) fn set_draft(&self, name: &mut String, address: &mut String, token: &mut String) {
        name.clone_from(&self.name);
        self.base.as_str().clone_into(address);
        token.clone_from(&self.token);
    }

    pub(super) fn root_in_browser(&self) -> String {
        self.base.to_string()
    }

    pub(super) fn notebook_in_browser(&self, path: &str) -> Result<String, String> {
        Ok(self.url(&["lab", "tree"], path)?.to_string())
    }

    fn url(&self, service: &[&str], path: &str) -> Result<Url, String> {
        let mut url = self.base.clone();
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| "Enter an HTTP or HTTPS Jupyter server URL.".to_owned())?;
        segments.pop_if_empty().extend(service.iter().copied());
        if !path.is_empty() {
            segments.extend(
                remote_segments(path).ok_or("The server returned an invalid notebook path.")?,
            );
        }
        drop(segments);
        Ok(url)
    }

    fn request(&self, root: &Path, remote: &str, cancelled: &AtomicBool) -> Result<Value, String> {
        let address = self.url(&["api", "contents"], remote)?;
        let mut config = String::from(
            "silent\nshow-error\ngloboff\nconnect-timeout = 5\nmax-time = 15\nmax-filesize = 4194304\nproto = \"=http,https\"\n",
        );
        if loopback(&self.base) {
            config.push_str("noproxy = \"*\"\n");
        }
        add_curl_option(&mut config, "url", address.as_str());
        add_curl_option(&mut config, "header", "Accept: application/json");
        if !self.token.is_empty() {
            add_curl_option(
                &mut config,
                "header",
                &format!("Authorization: token {}", self.token),
            );
        }
        let output = run_filter(
            root,
            "curl",
            &[
                "--disable",
                "--config",
                "-",
                "--write-out",
                "\n%{http_code}",
            ],
            config.as_bytes(),
            MAX_RESPONSE + 4,
            Duration::from_secs(17),
            cancelled,
        )
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                "Install curl and reopen the connection.".into()
            } else {
                format!("Couldn’t reach the Jupyter server. {error}")
            }
        })?;
        let (body, status) = split_response(&output)?;
        match status {
            200 => serde_json::from_slice(body)
                .map_err(|_| "The server did not return a Jupyter contents response.".into()),
            301..=399 => {
                Err("The server redirected this request. Use its Jupyter base URL.".into())
            }
            401 | 403 => {
                Err("Jupyter refused access. Update the connection token and retry.".into())
            }
            404 => {
                Err("The server or notebook path was not found. Check the Jupyter base URL.".into())
            }
            _ => Err(format!("The Jupyter server returned HTTP {status}.")),
        }
    }

    pub(super) fn list(
        &self,
        root: &Path,
        remote: &str,
        cancelled: &AtomicBool,
    ) -> Result<Directory, String> {
        let value = self.request(root, remote, cancelled)?;
        parse_directory(remote, value)
    }

    pub(super) fn import(
        &self,
        root: &Path,
        remote: &str,
        destination: &str,
        cancelled: &AtomicBool,
    ) -> Result<PathBuf, String> {
        let path = import_target(root, destination).map_err(|error| error.to_string())?;
        let envelope = self.request(root, remote, cancelled)?;
        let contents = notebook_contents(remote, envelope)?;
        if cancelled.load(Ordering::Relaxed) {
            return Err("The notebook import was cancelled.".into());
        }
        if import_target(root, destination).map_err(|error| error.to_string())? != path {
            return Err("The notebook destination changed during import.".into());
        }
        super::super::write_new(&path, &contents)
            .map_err(|error| format!("Couldn’t import the notebook. {error}"))?;
        Ok(path)
    }
}

/// A pasted server URL contains either no query parameters or a single token.
/// The address and token are separated before the address is displayed.
pub(super) fn parse_address(address: &str) -> Result<(Url, Option<String>), String> {
    let invalid = "Enter an HTTP or HTTPS Jupyter server base URL.";
    let mut url = Url::parse(address.trim()).map_err(|_| invalid.to_owned())?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(invalid.into());
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("Enter the server address and token separately.".into());
    }
    let mut token = None;
    for (key, value) in url.query_pairs() {
        if key != "token" || token.is_some() {
            return Err("Use a Jupyter base URL without extra query parameters.".into());
        }
        token = Some(value.into_owned());
    }
    url.set_query(None);
    {
        let path = url.path().trim_end_matches('/');
        let path = path
            .strip_suffix("/tree")
            .or_else(|| path.strip_suffix("/lab"));
        if path.is_some()
            && let Ok(mut segments) = url.path_segments_mut()
        {
            segments.pop_if_empty().pop();
        }
    }
    if !url.path().ends_with('/')
        && let Ok(mut segments) = url.path_segments_mut()
    {
        segments.push("");
    }
    Ok((url, token))
}

fn loopback(base: &Url) -> bool {
    match base.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

fn add_curl_option(config: &mut String, key: &str, value: &str) {
    config.push_str(key);
    config.push_str(" = \"");
    for character in value.chars() {
        if matches!(character, '\\' | '"') {
            config.push('\\');
        }
        config.push(character);
    }
    config.push_str("\"\n");
}

fn split_response(output: &[u8]) -> Result<(&[u8], u16), String> {
    let invalid = "The server response did not contain a valid HTTP status.".to_owned();
    let (body, status) = output
        .split_last_chunk::<4>()
        .ok_or_else(|| invalid.clone())?;
    if status[0] != b'\n' {
        return Err(invalid);
    }
    let code = std::str::from_utf8(&status[1..])
        .ok()
        .and_then(|code| code.parse().ok())
        .filter(|code| *code >= 100 && *code <= 599)
        .ok_or(invalid)?;
    Ok((body, code))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Directory,
    Notebook,
}

#[derive(Clone)]
pub(super) struct Entry {
    pub name: String,
    pub path: String,
    pub kind: Kind,
}

pub(super) struct Directory {
    pub path: String,
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

#[derive(Deserialize)]
struct Model {
    name: String,
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

fn remote_segments(path: &str) -> Option<impl DoubleEndedIterator<Item = &str>> {
    let segments = path.split('/');
    (!path.is_empty()
        && path.len() <= 4096
        && segments.clone().all(|part| {
            !matches!(part, "" | "." | "..")
                && !part.contains(['\\', '\0', '\n', '\r'])
                && !part.contains(char::is_control)
        }))
    .then_some(segments)
}

fn parse_directory(remote: &str, response: Value) -> Result<Directory, String> {
    if response["type"] != "directory" || response["path"].as_str() != Some(remote) {
        return Err("The server did not return the requested Jupyter folder.".into());
    }
    let entries = response["content"]
        .as_array()
        .ok_or("The server returned an invalid directory listing.")?;
    let mut children = Vec::new();
    let mut truncated = false;
    for entry in entries {
        let Ok(model) = Model::deserialize(entry) else {
            continue;
        };
        if remote_segments(&model.path).and_then(|mut parts| parts.next_back())
            != Some(model.name.as_str())
            || model.path.rsplit_once('/').map_or("", |(parent, _)| parent) != remote
        {
            continue;
        }
        let kind = match model.kind.as_str() {
            "directory" => Kind::Directory,
            "notebook" if model.name.ends_with(".ipynb") => Kind::Notebook,
            _ => continue,
        };
        if children.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        children.push(Entry {
            name: model.name,
            path: model.path,
            kind,
        });
    }
    children.sort_unstable_by(|a, b| {
        (a.kind != Kind::Directory, &a.name).cmp(&(b.kind != Kind::Directory, &b.name))
    });
    Ok(Directory {
        path: remote.into(),
        entries: children,
        truncated,
    })
}

fn notebook_contents(remote: &str, envelope: Value) -> Result<Vec<u8>, String> {
    if envelope["type"] != "notebook" || envelope["path"].as_str() != Some(remote) {
        return Err("The server did not return the requested notebook.".into());
    }
    let notebook = &envelope["content"];
    if notebook["nbformat"] != 4
        || notebook["cells"]
            .as_array()
            .is_none_or(|cells| cells.len() > 512)
    {
        return Err("Import an nbformat 4 notebook with at most 512 cells.".into());
    }
    let mut bytes = serde_json::to_vec_pretty(notebook)
        .map_err(|_| "The server notebook could not be decoded.")?;
    if bytes.len() >= MAX_FILE_BYTES {
        bytes = serde_json::to_vec(notebook)
            .map_err(|_| "The server notebook could not be decoded.")?;
    }
    if bytes.len() >= MAX_FILE_BYTES {
        return Err("The notebook is larger than Sill’s editor limit.".into());
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn import_target(root: &Path, destination: &str) -> io::Result<PathBuf> {
    let relative = Path::new(destination.trim());
    if relative
        .extension()
        .is_none_or(|extension| extension != "ipynb")
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::other(
            "Enter a project-relative .ipynb filename.",
        ));
    }
    let path = root.join(relative);
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Choose a destination folder."))?;
    let canonical = parent.canonicalize()?;
    if canonical != parent || !canonical.starts_with(root) {
        return Err(io::Error::other(
            "Choose an existing folder inside this project.",
        ));
    }
    if !parent.is_dir() {
        return Err(io::Error::other("Choose an existing destination folder."));
    }
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "The destination already exists.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encodes_remote_paths_and_keeps_tokens_out_of_addresses() {
        let connection = Connection::new(
            "Research",
            "https://example.test/user/me/tree/?token=confidential",
            "",
        )
        .unwrap();
        assert_eq!(connection.address(), "https://example.test/user/me/");
        assert_eq!(connection.token, "confidential");
        assert_eq!(
            connection
                .notebook_in_browser("a b/#notebook%.ipynb")
                .unwrap(),
            "https://example.test/user/me/lab/tree/a%20b/%23notebook%25.ipynb"
        );
        assert!(connection.notebook_in_browser("../bad.ipynb").is_err());
        assert!(Connection::new("x", "http://example.test/?token=abc", "").is_err());
        assert!(Connection::new("x", "http://127.0.0.1:8888/?token=abc", "").is_ok());
    }

    #[test]
    fn validates_contents_and_returns_only_direct_children() {
        let directory = parse_directory(
            "research",
            json!({
                "path": "research",
                "type": "directory",
                "content": [
                    {"type": "notebook", "path": "research/a.ipynb", "name": "a.ipynb"},
                    {"type": "notebook", "path": "elsewhere/a.ipynb", "name": "a.ipynb"},
                    {"type": "directory", "path": "research/reports", "name": "reports"},
                    {"type": "file", "path": "research/data.csv", "name": "data.csv"}
                ]
            }),
        )
        .unwrap();
        assert_eq!(directory.entries.len(), 2);
        assert!(directory.entries[0].kind == Kind::Directory);
        assert_eq!(directory.entries[1].path, "research/a.ipynb");
        assert_eq!(split_response(b"{\"content\":[]}\n200").unwrap().1, 200);
        assert!(split_response(b"did not connect").is_err());
    }

    #[test]
    #[ignore = "requires curl and permission to bind a local test socket"]
    fn uses_jupyter_authentication_for_listing_and_notebook_import() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            time::Instant,
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let worker = std::thread::spawn(move || {
            for (endpoint, response) in [
                (
                    "/user/me/api/contents",
                    r#"{"type":"directory","path":"","content":[{"type":"notebook","path":"a.ipynb","name":"a.ipynb"}]}"#,
                ),
                (
                    "/user/me/api/contents/a.ipynb",
                    r#"{"type":"notebook","path":"a.ipynb","content":{"nbformat":4,"nbformat_minor":5,"metadata":{},"cells":[]}}"#,
                ),
            ] {
                let deadline = Instant::now() + Duration::from_secs(8);
                let mut client = loop {
                    match listener.accept() {
                        Ok((client, _)) => break client,
                        Err(error)
                            if error.kind() == io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(15));
                        }
                        Err(error) => panic!("Fixture did not get a request: {error}"),
                    }
                };
                client.set_nonblocking(false).unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") && request.len() < 4096 {
                    let mut byte = [0];
                    client.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with(&format!("GET {endpoint} HTTP/")));
                assert!(request.contains("Authorization: token test-token\r\n"));
                assert!(!request.lines().next().unwrap().contains("test-token"));
                write!(
                    client,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                )
                .unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let connection =
            Connection::new("Test", &format!("http://{address}/user/me"), "test-token").unwrap();
        let cancelled = AtomicBool::new(false);
        let listing = connection.list(&root, "", &cancelled).unwrap();
        assert_eq!(listing.entries[0].name, "a.ipynb");
        let uploaded = connection
            .import(&root, "a.ipynb", "local.ipynb", &cancelled)
            .unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(uploaded).unwrap()).unwrap();
        assert_eq!(saved["nbformat"], 4);
        worker.join().unwrap();
    }

    #[test]
    fn imports_only_fresh_notebook_targets_inside_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        assert!(import_target(&root, "../other.ipynb").is_err());
        assert!(import_target(&root, "new.ipynb").is_ok());
        std::fs::write(root.join("new.ipynb"), "existing").unwrap();
        assert!(import_target(&root, "new.ipynb").is_err());
        assert!(notebook_contents("test.ipynb", json!({
            "path": "test.ipynb", "type": "notebook", "content": {"nbformat": 4, "cells": []}
        })).is_ok());
    }
}
