use super::{Document, Editor, Intelligence, Position, Span, Target};
use eframe::egui;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::{LazyLock, mpsc},
};

const MAX_SOURCE: usize = 256 * 1024;
static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[\t ]*(?:async[\t ]+)?def[\t ]+test_[a-zA-Z0-9_]*[\t ]*\(")
        .expect("valid test signature pattern")
});
static FIXTURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^@(?:pytest\.)?fixture(?:\(([^)]{0,1024})\))?[\t ]*\r?\n(?:@[^\r\n]+\r?\n)*(?:async[\t ]+)?def[\t ]+([a-zA-Z_]\w*)")
        .expect("valid fixture declaration pattern")
});
static ALIAS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bname\s*=\s*["']([a-zA-Z_]\w*)["']"#).expect("valid fixture name pattern")
});

pub(super) struct Fixtures {
    root: PathBuf,
    file: Option<PathBuf>,
    ancestors: Vec<Module>,
    pending: Option<mpsc::Receiver<Vec<Module>>>,
}

struct Module {
    path: PathBuf,
    fixtures: Vec<(String, Position)>,
}

impl Fixtures {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            file: None,
            ancestors: Vec::new(),
            pending: None,
        }
    }

    pub(super) fn poll(&mut self, editor: &Editor, ctx: &egui::Context) {
        let path = editor
            .active_path()
            .filter(|path| path.starts_with(&self.root) && is_test(path));
        if self.file.as_deref() != path {
            self.ancestors.clear();
            self.pending = None;
            self.file = path.map(Path::to_owned);
            if let Some(path) = path {
                let paths: Vec<_> = path
                    .parent()
                    .into_iter()
                    .flat_map(Path::ancestors)
                    .take_while(|path| path.starts_with(&self.root))
                    .take(32)
                    .map(|path| path.join("conftest.py"))
                    .collect();
                let (send, receive) = mpsc::sync_channel(1);
                let ctx = ctx.clone();
                let viewport = ctx.viewport_id();
                if std::thread::Builder::new()
                    .name("pytest fixture discovery".into())
                    .spawn(move || {
                        let modules = paths.into_iter().map(read_module).collect();
                        if send.send(modules).is_ok() {
                            ctx.request_repaint_of(viewport);
                        }
                    })
                    .is_ok()
                {
                    self.pending = Some(receive);
                }
            }
        }
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(modules) => {
                    self.ancestors = modules;
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
    }

    fn visible(
        &self,
        document: &Document,
        editor: &Editor,
    ) -> BTreeMap<String, (PathBuf, Position)> {
        let mut visible = BTreeMap::new();
        let same_module = definitions(&document.text);
        for (name, position) in same_module {
            visible.insert(name, (document.path.clone(), position));
        }
        if self.file.as_ref() == Some(&document.path) {
            for module in &self.ancestors {
                let open = editor
                    .documents()
                    .iter()
                    .find(|open| open.path == module.path)
                    .map(|open| definitions(&open.text));
                for (name, position) in open.as_ref().unwrap_or(&module.fixtures) {
                    visible
                        .entry(name.clone())
                        .or_insert_with(|| (module.path.clone(), *position));
                }
            }
        }
        visible
    }

    pub(super) fn completion(
        &self,
        target: &Target,
        document: &Document,
        editor: &Editor,
    ) -> Vec<Value> {
        let Some((caret, prefix)) = parameter(target, document) else {
            return Vec::new();
        };
        let mut visible = self.visible(document, editor);
        for name in [
            "capfd",
            "caplog",
            "capsys",
            "monkeypatch",
            "pytestconfig",
            "record_property",
            "recwarn",
            "request",
            "tmp_path",
            "tmp_path_factory",
        ] {
            visible.entry(name.into()).or_default();
        }
        let end = document.text[caret..]
            .find(|character| !word(character))
            .map_or(document.text.len(), |count| caret + count);
        let range = Span {
            start: Position::at(&document.text, caret - prefix.len()),
            end: Position::at(&document.text, end),
        };
        visible
            .into_keys()
            .filter(|name| name.starts_with(prefix))
            .take(48)
            .map(|name| {
                json!({"label": name, "detail": "pytest fixture", "kind": 6,
                              "textEdit": { "range": range, "newText": name }})
            })
            .collect()
    }
}

impl Intelligence {
    pub(super) fn go_to_fixture(&mut self, editor: &mut Editor) -> bool {
        let location = (|| {
            let target = Target::active(editor)?;
            let document = target.document(editor)?;
            let (caret, prefix) = parameter(&target, document)?;
            let suffix: String = document.text[caret..]
                .chars()
                .take_while(|ch| word(*ch))
                .collect();
            let name = format!("{prefix}{suffix}");
            self.pytest_fixtures.visible(document, editor).remove(&name)
        })();
        if let Some((path, position)) = location {
            self.jump(
                editor,
                &path,
                Span {
                    start: position,
                    end: position,
                },
            );
            true
        } else {
            false
        }
    }
}

pub(super) fn at_parameter(editor: &Editor) -> bool {
    Target::active(editor).is_some_and(|target| {
        target
            .document(editor)
            .is_some_and(|document| parameter(&target, document).is_some())
    })
}

pub(super) fn is_test(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py"))
        })
}

fn parameter<'a>(target: &Target, document: &'a Document) -> Option<(usize, &'a str)> {
    if !is_test(&target.path) || target.selection.start != target.selection.end {
        return None;
    }
    let caret = target.selection.end.offset(&document.text)?;
    let mut start = caret.saturating_sub(8192);
    while !document.text.is_char_boundary(start) {
        start += 1;
    }
    let before = &document.text[start..caret];
    let definition = DECLARATION.find_iter(before).last()?;
    let signature = &before[definition.end()..];
    if signature.contains([')', '#', '\'', '"']) {
        return None;
    }
    let prefix = signature.rsplit(',').next()?.trim_start();
    prefix.chars().all(word).then_some((caret, prefix))
}

fn word(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

fn definitions(text: &str) -> Vec<(String, Position)> {
    if text.len() > MAX_SOURCE || !text.contains("fixture") {
        return Vec::new();
    }
    let offsets = crate::test_discovery::python_statement_offsets(text);
    FIXTURE
        .captures_iter(text)
        .take(256)
        .filter_map(|capture| {
            offsets.binary_search(&capture.get(0)?.start()).ok()?;
            let function = capture.get(2)?;
            let name = capture
                .get(1)
                .and_then(|arguments| ALIAS.captures(arguments.as_str()))
                .and_then(|alias| alias.get(1))
                .map_or(function.as_str(), |name| name.as_str());
            Some((name.into(), Position::at(text, function.start())))
        })
        .collect()
}

fn read_module(path: PathBuf) -> Module {
    let fixtures = if fs::symlink_metadata(&path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= MAX_SOURCE as u64)
    {
        let mut text = String::new();
        match File::open(&path)
            .and_then(|file| file.take(MAX_SOURCE as u64 + 1).read_to_string(&mut text))
        {
            Ok(_) => definitions(&text),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    Module { path, fixtures }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixtures_resolve_custom_names_and_point_at_the_declaration() {
        let text = "import pytest\n@pytest.fixture(scope='module', name='resource')\ndef impl():\n    pass\n";
        let result = definitions(text);
        assert_eq!(
            result,
            [(
                "resource".into(),
                Position {
                    line: 2,
                    character: 4
                }
            )]
        );
    }
}
