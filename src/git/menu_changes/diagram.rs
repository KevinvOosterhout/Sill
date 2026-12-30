use super::{Cancellation, Result, command, execute, valid_path};
use crate::{editor::Syntax, search::file_symbols, theme::dialog};
use eframe::egui::{self, Color32, RichText};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 48;
const MAX_SOURCE_BYTES: usize = 128 * 1024;
const MAX_MEMBERS: usize = 24;

pub(super) struct Diagram {
    files: BTreeMap<PathBuf, Vec<FileNode>>,
    omitted: usize,
}

struct FileNode {
    name: String,
    change: Change,
    members: Vec<Member>,
    members_omitted: usize,
    relationships: Vec<Relationship>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Relationship {
    child: String,
    base: String,
    kind: &'static str,
}

struct Member {
    label: String,
    change: Change,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Added,
    Modified,
    Removed,
}

impl Change {
    fn style(self, colors: crate::theme::UiPalette) -> (&'static str, Color32) {
        match self {
            Self::Added => ("Added", colors.success),
            Self::Modified => ("Modified", colors.warning),
            Self::Removed => ("Removed", colors.error),
        }
    }
}

pub(super) fn load(
    root: &Path,
    head: Option<&str>,
    mut paths: Vec<PathBuf>,
    cancel: &Cancellation,
) -> Result<Diagram> {
    paths.sort_unstable();
    paths.dedup();
    let omitted = paths.len().saturating_sub(MAX_FILES);
    let mut files = BTreeMap::<_, Vec<_>>::new();
    for path in paths
        .into_iter()
        .take(MAX_FILES)
        .filter(|path| valid_path(path))
    {
        if cancel.cancelled() {
            return Err("The local changes diagram was cancelled.".into());
        }
        let current = source_on_disk(root, &path);
        let previous = head
            .and_then(|head| source_at_revision(root, head, &path, cancel))
            .unwrap_or_else(Source::missing);
        let change = match (previous.presence, current.presence) {
            (false, true) => Change::Added,
            (true, false) => Change::Removed,
            _ => Change::Modified,
        };
        let mut members = match (&previous.text, &current.text) {
            (Some(before), Some(after)) => changed_members(&path, before, after),
            (None, Some(after)) if !previous.presence => changed_members(&path, "", after),
            (Some(before), None) if !current.presence => changed_members(&path, before, ""),
            _ => Vec::new(),
        };
        let relationships = current
            .text
            .as_deref()
            .or(previous.text.as_deref())
            .map(|source| relationships(&path, source))
            .unwrap_or_default();
        let members_omitted = members.len().saturating_sub(MAX_MEMBERS);
        members.truncate(MAX_MEMBERS);
        let parent = path.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        files.entry(parent).or_default().push(FileNode {
            name,
            change,
            members,
            members_omitted,
            relationships,
        });
    }
    Ok(Diagram { files, omitted })
}

// Keep file-level changes visible even when the file is non-text or too large to inspect.
struct Source {
    presence: bool,
    text: Option<String>,
}

impl Source {
    fn missing() -> Self {
        Self {
            presence: false,
            text: None,
        }
    }

    fn from_bytes(bytes: Vec<u8>) -> Self {
        let text = (bytes.len() <= MAX_SOURCE_BYTES && !bytes.contains(&0))
            .then(|| String::from_utf8(bytes).ok())
            .flatten();
        Self {
            presence: true,
            text,
        }
    }
}

fn source_on_disk(root: &Path, path: &Path) -> Source {
    let full = root.join(path);
    let Ok(metadata) = fs::symlink_metadata(&full) else {
        return Source::missing();
    };
    let mut bytes = Vec::new();
    let safe_file = metadata.is_file()
        && metadata.len() <= MAX_SOURCE_BYTES as u64
        && full.canonicalize().is_ok_and(|path| path.starts_with(root));
    if safe_file
        && File::open(full)
            .and_then(|file| {
                file.take((MAX_SOURCE_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)
            })
            .is_ok()
    {
        Source::from_bytes(bytes)
    } else {
        Source {
            presence: true,
            text: None,
        }
    }
}

fn source_at_revision(
    root: &Path,
    revision: &str,
    path: &Path,
    cancel: &Cancellation,
) -> Option<Source> {
    let mut object = OsString::from(format!("{revision}:"));
    if cfg!(windows) {
        object.push(path.to_str()?.replace('\\', "/"));
    } else {
        object.push(path);
    }
    let mut size = command(root);
    size.args(["cat-file", "-s"]).arg(&object);
    let Ok(result) = execute(size, cancel) else {
        return Some(Source::missing());
    };
    let size = std::str::from_utf8(&result)
        .ok()?
        .trim()
        .parse::<usize>()
        .ok()?;
    if size > MAX_SOURCE_BYTES {
        return Some(Source {
            presence: true,
            text: None,
        });
    }
    let mut read = command(root);
    read.args(["cat-file", "blob"]).arg(object);
    Some(match execute(read, cancel) {
        Ok(bytes) => Source::from_bytes(bytes),
        Err(_) => Source {
            presence: true,
            text: None,
        },
    })
}

fn changed_members(path: &Path, before: &str, after: &str) -> Vec<Member> {
    let before = declarations(path, before);
    let after = declarations(path, after);
    let mut changes = BTreeMap::new();
    for (key, body) in &before {
        match after.get(key) {
            None => {
                changes.insert(key, Change::Removed);
            }
            Some(current) if body != current => {
                changes.insert(key, Change::Modified);
            }
            _ => (),
        }
    }
    for key in after.keys().filter(|key| !before.contains_key(*key)) {
        changes.insert(key, Change::Added);
    }
    changes
        .into_iter()
        .map(|((name, _), change)| Member {
            label: name.clone(),
            change,
        })
        .collect()
}

fn declarations<'a>(path: &Path, source: &'a str) -> BTreeMap<(String, usize), &'a str> {
    if !matches!(
        Syntax::from_path(path),
        Syntax::Rust | Syntax::Python | Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue
    ) {
        return BTreeMap::new();
    }
    let mut lines = vec![0];
    lines.extend(source.match_indices('\n').map(|(index, _)| index + 1));
    let symbols: Vec<_> = file_symbols(path, source)
        .into_iter()
        .filter_map(|(name, span)| Some((name, *lines.get(span.start.line as usize)?)))
        .collect();
    let mut occurrences = BTreeMap::<_, usize>::new();
    let mut members = BTreeMap::new();
    for (index, (name, start)) in symbols.iter().enumerate() {
        let end = symbols
            .get(index + 1)
            .map_or(source.len(), |(_, offset)| *offset);
        let body = source[*start..end].trim();
        let duplicate = occurrences.entry(name).or_default();
        members.insert((name.clone(), *duplicate), body);
        *duplicate += 1;
    }
    members
}

fn relationships(path: &Path, source: &str) -> Vec<Relationship> {
    let syntax = Syntax::from_path(path);
    let lines: Vec<_> = source.lines().collect();
    let mut relations = BTreeSet::new();
    for (name, span) in file_symbols(path, source) {
        let Some(line) = lines.get(span.start.line as usize) else {
            continue;
        };
        let start = crate::lsp::Position {
            line: 0,
            character: span.start.character,
        };
        let Some(at) = start.offset(line) else {
            continue;
        };
        let prefix = line[..at].split_whitespace().last();
        let body = line.get(at + name.len()..).unwrap_or_default().trim_start();
        let mut add = |kind, target: &str| {
            if let Some(base) = base_name(target) {
                relations.insert(Relationship {
                    child: name.clone(),
                    base: base.to_owned(),
                    kind,
                });
            }
        };
        match (syntax, prefix) {
            (Syntax::Python, Some("class")) => {
                if let Some((bases, _)) =
                    body.strip_prefix('(').and_then(|body| body.split_once(')'))
                {
                    for base in bases.split(',') {
                        add("extends", base);
                    }
                }
            }
            (
                Syntax::JavaScript | Syntax::TypeScript | Syntax::Vue,
                Some("class" | "interface"),
            ) => {
                let header = body.split('{').next().unwrap_or_default();
                if let Some((left, bases)) = header.split_once("implements ") {
                    for base in bases.split(',') {
                        add("implements", base);
                    }
                    if let Some((_, parents)) = left.split_once("extends ") {
                        for base in parents.split(',') {
                            add("extends", base);
                        }
                    }
                } else if let Some((_, parents)) = header.split_once("extends ") {
                    for base in parents.split(',') {
                        add("extends", base);
                    }
                }
            }
            (Syntax::Rust, Some("trait")) => {
                if let Some(bases) = body.strip_prefix(':') {
                    let bases = bases.split(['{', ';']).next().unwrap_or_default();
                    for base in bases.split('+') {
                        add("extends", base);
                    }
                }
            }
            _ => (),
        }
        if relations.len() >= MAX_MEMBERS {
            break;
        }
    }
    relations.into_iter().take(MAX_MEMBERS).collect()
}

fn base_name(text: &str) -> Option<&str> {
    let text = text.trim();
    if !text.starts_with(|character: char| character.is_alphabetic() || character == '_') {
        return None;
    }
    let end = text
        .find(|character: char| {
            !(character.is_alphanumeric() || matches!(character, '_' | '.' | ':'))
        })
        .unwrap_or(text.len());
    let tail = text[end..].trim_start();
    if tail.is_empty() || tail.starts_with(['<', '[']) {
        Some(&text[..end])
    } else {
        None
    }
}

pub(super) fn show(ui: &mut egui::Ui, diagram: &Diagram) {
    ui.weak("Changed files grouped by package. Declaration changes are drawn from saved Rust, Python, JavaScript, TypeScript, and Vue files.");
    if diagram.omitted > 0 {
        ui.weak(format!(
            "Showing {MAX_FILES} files. {} additional changed files.",
            diagram.omitted
        ));
    }
    if diagram.files.is_empty() {
        ui.label("No local changes to diagram.");
        return;
    }
    egui::ScrollArea::vertical()
        .max_height(dialog::remaining_height(ui, 14.0).max(64.0))
        .show(ui, |ui| {
            for (package, files) in &diagram.files {
                let name = if package.as_os_str().is_empty() {
                    "Repository root".into()
                } else {
                    package.display().to_string()
                };
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.take_available_width();
                    ui.label(RichText::new(format!("«package» {name}")).strong());
                    ui.horizontal_wrapped(|ui| {
                        for file in files {
                            crate::tool_window::preview_frame(ui.ctx()).show(ui, |ui| {
                                ui.set_max_width(235.0);
                                node(ui, &file.name, file.change, true);
                                if !file.members.is_empty() {
                                    ui.separator();
                                    for member in &file.members {
                                        node(ui, &member.label, member.change, false);
                                    }
                                }
                                for relation in &file.relationships {
                                    let label = format!(
                                        "{} {} → {}",
                                        relation.child, relation.kind, relation.base
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&label)
                                                .color(ui.visuals().weak_text_color()),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(label);
                                }
                                if file.members_omitted > 0 {
                                    ui.weak(format!("{} more declarations", file.members_omitted));
                                }
                            });
                        }
                    });
                });
            }
        });
}

fn node(ui: &mut egui::Ui, name: &str, change: Change, bold: bool) {
    let (label, color) = change.style(crate::theme::colors(ui.ctx()));
    let text = if bold {
        RichText::new(name).strong()
    } else {
        RichText::new(name).monospace()
    };
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(color, label);
        ui.add(egui::Label::new(text).truncate())
            .on_hover_text(name);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagram_reads_simple_inheritance_without_treating_comments_as_types() {
        let python =
            "class Derived(base.Base, Mix, metaclass=Meta):\n    pass\n# class Fake(Other):\n";
        let bases: Vec<_> = relationships(Path::new("types.py"), python)
            .into_iter()
            .map(|edge| (edge.kind, edge.base))
            .collect();
        assert_eq!(
            bases,
            [("extends", "Mix".into()), ("extends", "base.Base".into())]
        );
        let typescript = "class Model extends Base<T> implements Service { }\n";
        let bases: Vec<_> = relationships(Path::new("types.ts"), typescript)
            .into_iter()
            .map(|edge| (edge.kind, edge.base))
            .collect();
        assert_eq!(
            bases,
            [("extends", "Base".into()), ("implements", "Service".into())]
        );
        let rust = "trait Leaf: Root + std::fmt::Debug + 'static {}\n";
        let bases: Vec<_> = relationships(Path::new("types.rs"), rust)
            .into_iter()
            .map(|edge| edge.base)
            .collect();
        assert_eq!(bases, ["Root", "std::fmt::Debug"]);
    }

    #[test]
    fn diagram_distinguishes_added_removed_and_modified_declarations() {
        let before = "struct Removed {}\nfn changed() -> i32 { 1 }\nfn unchanged() {}\n";
        let after = "struct Added {}\nfn changed() -> i32 { 2 }\nfn unchanged() {}\n";
        let members = changed_members(Path::new("sample.rs"), before, after);
        assert_eq!(members.len(), 3);
        assert!(
            members
                .iter()
                .any(|member| member.label == "Added" && member.change == Change::Added)
        );
        assert!(
            members
                .iter()
                .any(|member| member.label == "Removed" && member.change == Change::Removed)
        );
        assert!(
            members
                .iter()
                .any(|member| member.label == "changed" && member.change == Change::Modified)
        );
    }
}
