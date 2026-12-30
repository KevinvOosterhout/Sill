use super::{Inputs, Plan, Source};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    ShellFor,
    ShellWhile,
    ShellUntil,
    JasmineSuite,
    JasmineSpec,
    JasmineBeforeEach,
    JasmineAfterEach,
    QUnitTest,
    QUnitSetup,
    QUnitTeardown,
    MarkdownLink,
    MarkdownContents,
    MarkdownTable,
    MarkdownImage,
}

impl Action {
    pub(super) const ITEMS: [(&'static str, Self); 14] = [
        ("For Loop", Self::ShellFor),
        ("While Loop", Self::ShellWhile),
        ("Until Loop", Self::ShellUntil),
        ("Jasmine Suite", Self::JasmineSuite),
        ("Jasmine Spec", Self::JasmineSpec),
        ("Jasmine beforeEach", Self::JasmineBeforeEach),
        ("Jasmine afterEach", Self::JasmineAfterEach),
        ("QUnit Test", Self::QUnitTest),
        ("QUnit Setup", Self::QUnitSetup),
        ("QUnit TearDown", Self::QUnitTeardown),
        ("Create Link", Self::MarkdownLink),
        ("Generate Table Of Contents", Self::MarkdownContents),
        ("Insert Table", Self::MarkdownTable),
        ("Insert Image", Self::MarkdownImage),
    ];

    pub(super) fn info(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::ShellFor => (
                "For Loop",
                "Loop variable",
                "Word list",
                "Select complete shell lines to wrap, or place the caret on an empty line.",
            ),
            Self::ShellWhile => (
                "While Loop",
                "Condition command",
                "",
                "Select complete shell lines to wrap, or place the caret on an empty line.",
            ),
            Self::ShellUntil => (
                "Until Loop",
                "Condition command",
                "",
                "Select complete shell lines to wrap, or place the caret on an empty line.",
            ),
            Self::JasmineSuite => (
                "Jasmine Suite",
                "Suite name",
                "",
                "Insert a describe block on an empty line.",
            ),
            Self::JasmineSpec => (
                "Jasmine Spec",
                "Spec name",
                "",
                "Insert a pending it block on an empty line.",
            ),
            Self::JasmineBeforeEach => (
                "Jasmine beforeEach",
                "",
                "",
                "Insert a beforeEach hook on an empty line in the suite.",
            ),
            Self::JasmineAfterEach => (
                "Jasmine afterEach",
                "",
                "",
                "Insert an afterEach hook on an empty line in the suite.",
            ),
            Self::QUnitTest => (
                "QUnit Test",
                "Test name",
                "",
                "Insert a test with an expected assertion on an empty line.",
            ),
            Self::QUnitSetup => (
                "QUnit Setup",
                "Hooks parameter",
                "",
                "Place the caret inside a QUnit.module callback. Use its hooks parameter name.",
            ),
            Self::QUnitTeardown => (
                "QUnit TearDown",
                "Hooks parameter",
                "",
                "Place the caret inside a QUnit.module callback. Use its hooks parameter name.",
            ),
            Self::MarkdownLink => (
                "Create Link",
                "Link text (optional if selected)",
                "Destination",
                "Select the link text or enter a label. Use a URL or a project-relative path.",
            ),
            Self::MarkdownContents => (
                "Generate Table Of Contents",
                "",
                "",
                "Insert a linked list of headings on an empty line. Run it again to refresh the existing list.",
            ),
            Self::MarkdownTable => (
                "Insert Table",
                "Columns",
                "Body rows",
                "Insert a Markdown table on an empty line.",
            ),
            Self::MarkdownImage => (
                "Insert Image",
                "Alternative text (optional if selected)",
                "Image location",
                "Use a URL or a project-relative path.",
            ),
        }
    }

    pub(super) fn defaults(self) -> Inputs {
        let (name, details) = match self {
            Self::ShellFor => ("item", "\"$@\""),
            Self::ShellWhile => ("read -r line", ""),
            Self::ShellUntil => ("true", ""),
            Self::MarkdownTable => ("3", "2"),
            Self::QUnitSetup | Self::QUnitTeardown => ("hooks", ""),
            _ => ("", ""),
        };
        Inputs {
            name: name.into(),
            details: details.into(),
        }
    }

    pub(super) fn optional_name(self) -> bool {
        matches!(self, Self::MarkdownLink | Self::MarkdownImage)
    }
}

pub(super) fn available_path(action: Action, path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    match action {
        Action::ShellFor | Action::ShellWhile | Action::ShellUntil => {
            matches!(extension, "sh" | "bash" | "zsh" | "ksh" | "bats")
                || path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        matches!(
                            name,
                            ".bashrc" | ".bash_profile" | ".zshrc" | ".zprofile" | ".profile"
                        )
                    })
        }
        Action::MarkdownLink
        | Action::MarkdownContents
        | Action::MarkdownTable
        | Action::MarkdownImage => {
            matches!(extension, "md" | "markdown" | "mdown" | "mkd")
        }
        _ => matches!(
            extension,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"
        ),
    }
}

pub(super) fn plan(action: Action, source: &Source, inputs: &Inputs) -> Result<Plan, String> {
    let selected = source
        .text
        .get(source.selection.clone())
        .ok_or("Select valid source text.")?;
    let text = match action {
        Action::ShellFor | Action::ShellWhile | Action::ShellUntil => {
            shell(action, source, inputs)?
        }
        Action::MarkdownLink | Action::MarkdownImage => {
            let label = if inputs.name.trim().is_empty() {
                selected.trim()
            } else {
                inputs.name.trim()
            };
            if label.is_empty() && matches!(action, Action::MarkdownLink) {
                return Err("Select link text or enter a label.".into());
            }
            if label.contains(['\n', '\r']) {
                return Err("Use a single-line label.".into());
            }
            let label = label
                .replace('\\', "\\\\")
                .replace('[', "\\[")
                .replace(']', "\\]");
            let destination = destination(inputs.details.trim())?;
            let marker = if matches!(action, Action::MarkdownImage) {
                "!"
            } else {
                ""
            };
            replaced(
                source,
                source.selection.clone(),
                &format!("{marker}[{label}](<{destination}>)"),
            )
        }
        Action::MarkdownContents => toc(source)?,
        Action::MarkdownTable => {
            let columns = count(&inputs.name, 1, 24, "columns")?;
            let rows = count(&inputs.details, 0, 100, "body rows")?;
            let header = (1..=columns)
                .map(|column| format!(" Column {column} |"))
                .collect::<String>();
            let separator = " --- |".repeat(columns);
            let row = "   |".repeat(columns);
            let rows = format!("\n|{row}").repeat(rows);
            insert_block(source, &format!("|{header}\n|{separator}{rows}"))?
        }
        _ => insert_block(source, &test_block(action, inputs)?)?,
    };
    Ok(Plan {
        text,
        creates: Vec::new(),
    })
}

fn replaced(source: &Source, range: std::ops::Range<usize>, value: &str) -> String {
    let mut text = source.text.clone();
    text.replace_range(range, value);
    text
}

fn insert_block(source: &Source, block: &str) -> Result<String, String> {
    let start = source.text[..source.selection.start]
        .rfind('\n')
        .map_or(0, |offset| offset + 1);
    let end = source.text[source.selection.end..]
        .find('\n')
        .map_or(source.text.len(), |offset| source.selection.end + offset);
    let line = &source.text[start..end];
    if !line.trim().is_empty() || line.contains('\n') {
        return Err("Place the caret on an empty line to insert this block.".into());
    }
    let body = block
        .lines()
        .map(|part| {
            if part.is_empty() {
                String::new()
            } else {
                format!("{line}{part}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(replaced(source, start..end, &body))
}

fn shell(action: Action, source: &Source, inputs: &Inputs) -> Result<String, String> {
    let selected = &source.text[source.selection.clone()];
    let name = inputs.name.trim();
    let details = inputs.details.trim();
    if name.is_empty() || name.contains(['\n', '\r']) || details.contains(['\n', '\r']) {
        return Err("Enter a one-line shell expression.".into());
    }
    let header = match action {
        Action::ShellFor => {
            if !name
                .as_bytes()
                .first()
                .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                || details.is_empty()
            {
                return Err("Enter a shell variable and a nonempty word list.".into());
            }
            format!("for {name} in {details}; do")
        }
        Action::ShellWhile => format!("while {name}; do"),
        Action::ShellUntil => format!("until {name}; do"),
        _ => unreachable!(),
    };
    if selected.trim().is_empty() {
        return insert_block(source, &format!("{header}\n    :\ndone"));
    }
    let before = source.text[..source.selection.start]
        .rsplit('\n')
        .next()
        .unwrap_or_default();
    let last = selected.trim_end_matches('\n');
    let after = source.text[source.selection.start + last.len()..]
        .split('\n')
        .next()
        .unwrap_or_default();
    if !before.trim().is_empty() || !after.trim().is_empty() {
        return Err("Select complete shell lines to wrap in the loop.".into());
    }
    let first = selected.lines().next().unwrap_or_default();
    let leading = &first[..first.len() - first.trim_start_matches([' ', '\t']).len()];
    let indent = format!("{before}{leading}");
    let trailing = &selected[last.len()..];
    Ok(replaced(
        source,
        source.selection.clone(),
        &format!("{leading}{header}\n{before}{last}\n{indent}done{trailing}"),
    ))
}

fn test_block(action: Action, inputs: &Inputs) -> Result<String, String> {
    let title = inputs.name.trim();
    if matches!(
        action,
        Action::JasmineSuite | Action::JasmineSpec | Action::QUnitTest
    ) && (title.is_empty() || title.contains(['\n', '\r']))
    {
        return Err("Enter a one-line name for the suite or test.".into());
    }
    if matches!(action, Action::QUnitSetup | Action::QUnitTeardown) {
        let start = |ch: u8| ch.is_ascii_alphabetic() || matches!(ch, b'_' | b'$');
        if !title.as_bytes().first().is_some_and(|&ch| start(ch))
            || !title.bytes().all(|ch| start(ch) || ch.is_ascii_digit())
        {
            return Err("Enter the QUnit module’s hooks parameter name.".into());
        }
        let (hook, instruction) = if matches!(action, Action::QUnitSetup) {
            ("beforeEach", "Set up the test.")
        } else {
            ("afterEach", "Clean up after the test.")
        };
        return Ok(format!(
            "{title}.{hook}(function () {{\n  // {instruction}\n}});"
        ));
    }
    let title = serde_json::to_string(title).expect("a string is JSON serializable");
    let snippet = match action {
        Action::JasmineSuite => format!("describe({title}, () => {{\n  // Add specs here.\n}});"),
        Action::JasmineSpec => {
            format!("it({title}, () => {{\n  pending(\"Add expectations\");\n}});")
        }
        Action::JasmineBeforeEach => "beforeEach(() => {\n  // Set up the spec.\n});".into(),
        Action::JasmineAfterEach => "afterEach(() => {\n  // Clean up after the spec.\n});".into(),
        Action::QUnitTest => format!(
            "QUnit.test({title}, (assert) => {{\n  assert.expect(1);\n  // Add an assertion.\n}});"
        ),
        _ => unreachable!(),
    };
    Ok(snippet)
}

fn count(value: &str, low: usize, high: usize, label: &str) -> Result<usize, String> {
    value
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|value| (low..=high).contains(value))
        .ok_or_else(|| format!("Enter {low} to {high} {label}."))
}

fn destination(path: &str) -> Result<String, String> {
    if path.is_empty() || path.chars().any(|ch| ch.is_control()) {
        return Err("Enter a valid Markdown destination.".into());
    }
    let encoded = path
        .replace(' ', "%20")
        .replace('\\', "%5C")
        .replace('<', "%3C")
        .replace('>', "%3E");
    if let Ok(url) = url::Url::parse(&encoded)
        && !matches!(url.scheme(), "http" | "https" | "mailto")
    {
        return Err("Use an HTTP, HTTPS, mail, or relative Markdown destination.".into());
    }
    Ok(encoded)
}

const TOC_START: &str = "<!-- toc -->";
const TOC_END: &str = "<!-- /toc -->";

fn toc(source: &Source) -> Result<String, String> {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for (offset, line) in markdown_lines(&source.text) {
        let marker = line.trim();
        let start = offset + line.len() - line.trim_start().len();
        match marker {
            TOC_START => starts.push(start),
            TOC_END => ends.push(start),
            _ => {}
        }
    }
    let existing = match (starts.as_slice(), ends.as_slice()) {
        ([], []) => None,
        ([from], [to]) if from < to => Some(*from..*to + TOC_END.len()),
        _ => return Err("Keep a single matched pair of table-of-contents markers.".into()),
    };
    let before = existing
        .as_ref()
        .map_or(source.text.as_str(), |range| &source.text[..range.start]);
    let after = existing
        .as_ref()
        .map_or("", |range| &source.text[range.end..]);
    let joined = format!("{before}\n\n{after}");
    let headings = headings(&joined);
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut contents = TOC_START.to_owned();
    let mut levels = Vec::new();
    for (level, heading) in headings {
        let label = markdown_heading_text(heading);
        if label.is_empty() {
            continue;
        }
        let slug: String = label
            .to_lowercase()
            .chars()
            .filter_map(|ch| {
                if ch.is_alphanumeric() || matches!(ch, '-' | '_') {
                    Some(ch)
                } else if ch.is_whitespace() {
                    Some('-')
                } else {
                    None
                }
            })
            .collect();
        if slug.is_empty() {
            continue;
        }
        let counter = seen.entry(slug.clone()).or_default();
        let unique = loop {
            let proposed = if *counter == 0 {
                slug.clone()
            } else {
                format!("{slug}-{counter}")
            };
            *counter += 1;
            if used.insert(proposed.clone()) {
                break proposed;
            }
        };
        let label = label
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]");
        while levels.last().is_some_and(|previous| *previous >= level) {
            levels.pop();
        }
        contents.push_str(&format!(
            "\n{}- [{label}](#{unique})",
            "  ".repeat(levels.len())
        ));
        levels.push(level);
    }
    if contents == TOC_START {
        return Err("Add text to a Markdown heading before generating the contents.".into());
    }
    contents.push('\n');
    contents.push_str(TOC_END);
    match existing {
        Some(range) => Ok(replaced(source, range, &contents)),
        None => insert_block(source, &contents),
    }
}

fn markdown_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    let mut fence = None;
    let mut comment = false;
    let front_matter_end = text.strip_prefix("---\n").and_then(|rest| {
        let end = rest.find("\n---\n")?;
        rest[..end]
            .lines()
            .any(|line| line.contains(':'))
            .then_some(end + 9)
    });
    text.split_inclusive('\n').filter_map(move |part| {
        let start = offset;
        offset += part.len();
        if front_matter_end.is_some_and(|end| start < end) {
            return None;
        }
        let line = part.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        let marker = trimmed
            .as_bytes()
            .first()
            .copied()
            .filter(|ch| matches!(ch, b'`' | b'~'));
        let run = marker.map_or(0, |ch| {
            trimmed.bytes().take_while(|byte| *byte == ch).count()
        });
        if let Some((ch, width)) = fence {
            if marker == Some(ch) && run >= width && trimmed[run..].trim().is_empty() {
                fence = None;
            }
            return None;
        }
        if comment {
            comment = !trimmed.contains("-->");
            return None;
        }
        if let Some(marker) = marker
            && run >= 3
            && line.len() - line.trim_start().len() <= 3
        {
            fence = Some((marker, run));
            return None;
        }
        if trimmed.starts_with("<!--") && !trimmed.contains("-->") {
            comment = true;
            return None;
        }
        Some((start, line))
    })
}

fn headings(text: &str) -> Vec<(usize, &str)> {
    let mut result = Vec::new();
    let mut lines = markdown_lines(text).peekable();
    while let Some((offset, line)) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("<!--")
            || line.len() - line.trim_start().len() > 3
        {
            continue;
        }
        let level = trimmed.bytes().take_while(|&ch| ch == b'#').count();
        if (1..=6).contains(&level) && trimmed[level..].starts_with(char::is_whitespace) {
            let label = trimmed[level..].trim();
            let clean = label.trim_end_matches('#');
            let label = if clean.ends_with(char::is_whitespace) {
                clean.trim_end()
            } else {
                label
            };
            if !label.is_empty() {
                result.push((level, label));
            }
        } else if !trimmed.starts_with(['#', '>', '|', '<', '-', '+', '*'])
            && let Some((next_offset, next)) = lines.peek().copied()
            && next_offset <= offset + line.len() + 2
            && !next.trim().is_empty()
        {
            for (marker, level) in [(b'=', 1), (b'-', 2)] {
                if next.trim().bytes().all(|byte| byte == marker) {
                    result.push((level, trimmed));
                    lines.next();
                    break;
                }
            }
        }
    }
    result
}

fn markdown_heading_text(text: &str) -> String {
    static LINKS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"!?\[([^\]]+)\]\([^)]*\)|</?[A-Za-z][^>]*>")
            .expect("static Markdown heading regex")
    });
    let text = LINKS.replace_all(text, "$1");
    text.replace(['`', '*'], "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(path: &str, text: &str, selection: std::ops::Range<usize>) -> Source {
        Source {
            root: "/project".into(),
            path: Path::new("/project").join(path),
            text: text.into(),
            selection,
        }
    }

    #[test]
    fn markdown_toc_updates_only_markers_and_skips_fenced_headings() {
        let text = "\n# Café\n## [First](./first.md)\n\n```md\n# Hidden\n```\n\nFirst\n-----\n";
        let action = Action::MarkdownContents;
        let output = plan(action, &source("guide.md", text, 0..0), &Inputs::default())
            .unwrap()
            .text;
        assert!(output.contains("- [Café](#café)\n  - [First](#first)\n  - [First](#first-1)"));
        assert!(!output.contains("[Hidden]"));
        let refreshed = plan(
            action,
            &source("guide.md", &output, 0..0),
            &Inputs::default(),
        )
        .unwrap();
        assert_eq!(output, refreshed.text);
    }

    #[test]
    fn markdown_toc_preserves_fenced_markers_and_nests_skipped_heading_levels() {
        let text =
            "\n# Topic\n#### Leaf\n\n```md\n<!-- toc -->\nexample here\n<!-- /toc -->\n```\n";
        let generated = plan(
            Action::MarkdownContents,
            &source("guide.md", text, 0..0),
            &Inputs::default(),
        )
        .unwrap()
        .text;
        assert!(generated.starts_with("<!-- toc -->\n- [Topic](#topic)\n  - [Leaf](#leaf)"));
        assert!(generated.contains("```md\n<!-- toc -->\nexample here\n<!-- /toc -->\n```"));
    }

    #[test]
    fn link_and_image_quote_paths_and_keep_surrounding_source() {
        let text = "Visit [our guide] today.";
        let output = plan(
            Action::MarkdownLink,
            &source("guide.md", text, 6..17),
            &Inputs {
                name: String::new(),
                details: "docs/a (b).md".into(),
            },
        )
        .unwrap()
        .text;
        assert_eq!(output, "Visit [\\[our guide\\]](<docs/a%20(b).md>) today.");
    }

    #[test]
    fn loop_wrapping_preserves_heredoc_delimiters_and_body_bytes() {
        let text = "cat <<EOF\n  literal line\nEOF\n";
        let action = Action::ShellFor;
        let output = plan(
            action,
            &source("task.sh", text, 0..text.len()),
            &action.defaults(),
        )
        .unwrap()
        .text;
        assert_eq!(output, format!("for item in \"$@\"; do\n{text}done\n"));
    }

    #[test]
    fn loops_wrap_indented_lines_and_generate_reviewable_test_stubs() {
        let text = "  echo hi\n  printf done\n";
        let output = plan(
            Action::ShellFor,
            &source("task.sh", text, 2..text.len()),
            &Action::ShellFor.defaults(),
        )
        .unwrap()
        .text;
        assert_eq!(
            output,
            "  for item in \"$@\"; do\n  echo hi\n  printf done\n  done\n"
        );
        let output = plan(
            Action::JasmineSpec,
            &source("spec.ts", "  \n", 2..2),
            &Inputs {
                name: "checks \"quotes\"".into(),
                details: String::new(),
            },
        )
        .unwrap()
        .text;
        assert!(output.contains(r#"it("checks \"quotes\"", () => {"#));
        assert!(output.contains("pending("));
    }
}
