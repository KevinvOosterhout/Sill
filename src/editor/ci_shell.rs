use super::{EditorPalette, FontId, LayoutJob, Syntax, append_color};
use std::path::Path;

pub(crate) fn supports(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    (name == ".gitlab-ci.yml"
        || name == ".gitlab-ci.yaml"
        || name.ends_with(".gitlab-ci.yml")
        || name.ends_with(".gitlab-ci.yaml"))
        || (matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("yml" | "yaml")
        ) && path.parent().is_some_and(|parent| {
            parent
                .components()
                .any(|entry| entry.as_os_str() == ".gitlab")
        }))
}

struct Section {
    indent: usize,
    block: Option<usize>,
}

#[derive(Default)]
struct JobScope<'a> {
    root: &'a str,
    child: Option<(usize, &'a str)>,
}

pub(super) fn highlight(text: &str, font: &FontId, palette: &EditorPalette) -> LayoutJob {
    let mut job = LayoutJob {
        text: text.into(),
        ..LayoutJob::default()
    };
    let mut section: Option<Section> = None;
    let mut scope = JobScope::default();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let command = if trimmed.is_empty() {
            None
        } else {
            command_start(trimmed, indent, &mut scope, &mut section)
                .map(|(start, quoted)| (indent + start, quoted))
        };
        let end = offset + line.len();
        if let Some((command, quoted)) = command {
            let at = offset + command;
            yaml(&mut job, text, offset, at, font, palette);
            if quoted {
                scalar(&mut job, text, at, end, font, palette);
            } else {
                shell(&mut job, text, at, end, font, palette);
            }
        } else {
            yaml(&mut job, text, offset, end, font, palette);
        }
        let next = text[end..].strip_prefix('\r').map_or(end, |_| end + 1);
        let next = text[next..].strip_prefix('\n').map_or(next, |_| next + 1);
        if next > end {
            append_color(&mut job, end..next, palette.text, font);
        }
        offset = next;
    }
    job
}

fn command_start<'a>(
    line: &'a str,
    indent: usize,
    scope: &mut JobScope<'a>,
    section: &mut Option<Section>,
) -> Option<(usize, bool)> {
    if let Some(active) = section.as_mut() {
        if active.block.is_some_and(|depth| indent > depth) {
            return Some((0, false));
        }
        active.block = None;
        if indent >= active.indent {
            if let Some(command) = line.strip_prefix('-').filter(|text| text.starts_with(' ')) {
                let command = command.trim_start();
                if block_marker(command) {
                    active.block = Some(indent);
                    return None;
                }
                return scalar_offset(line, command).map(|start| (start, true));
            }
            if line.starts_with('#') {
                return None;
            }
        }
        *section = None;
    }
    if line.starts_with(['#', '-', '?']) {
        return None;
    }
    let (key, value) = line.split_once(':')?;
    let key = key.trim_matches(['\'', '"']);
    let eligible = if indent == 0 {
        scope.root = key;
        scope.child = None;
        matches!(key, "before_script" | "after_script")
    } else if matches!(
        scope.root,
        "" | "variables" | "workflow" | "include" | "stages" | "spec"
    ) {
        false
    } else if scope.child.is_none_or(|(depth, _)| indent <= depth) {
        scope.child = Some((indent, key));
        matches!(key, "script" | "before_script" | "after_script")
    } else {
        scope.child.is_some_and(|(_, key)| key == "hooks") && key == "pre_get_sources_script"
    };
    if !eligible {
        return None;
    }
    let value = value.trim_start();
    if value.is_empty() || value.starts_with(['#', '&']) || block_marker(value) {
        *section = Some(Section {
            indent,
            block: block_marker(value).then_some(indent),
        });
        return None;
    }
    scalar_offset(line, value).map(|start| (start, true))
}

fn block_marker(value: &str) -> bool {
    value.split_whitespace().next().is_some_and(|header| {
        header.starts_with(['|', '>'])
            && header[1..]
                .bytes()
                .all(|byte| matches!(byte, b'-' | b'+' | b'1'..=b'9'))
    })
}

fn scalar_offset(line: &str, value: &str) -> Option<usize> {
    (!value.is_empty() && !value.starts_with(['#', '[', '{', '*', '!']))
        .then_some(line.len() - value.len())
}

fn yaml(
    job: &mut LayoutJob,
    text: &str,
    mut from: usize,
    to: usize,
    font: &FontId,
    palette: &EditorPalette,
) {
    while from < to {
        let (size, token) = Syntax::Yaml.token(&text[from..to]);
        append_color(job, from..from + size, token.color(palette), font);
        from += size;
    }
}

fn scalar(
    job: &mut LayoutJob,
    text: &str,
    from: usize,
    to: usize,
    font: &FontId,
    palette: &EditorPalette,
) {
    let source = &text[from..to];
    if let Some(end) = yaml_quote_end(source) {
        append_color(job, from..from + 1, palette.string, font);
        shell(job, text, from + 1, from + end, font, palette);
        append_color(job, from + end..from + end + 1, palette.string, font);
        yaml(job, text, from + end + 1, to, font, palette);
    } else {
        shell(job, text, from, to, font, palette);
    }
}

fn yaml_quote_end(text: &str) -> Option<usize> {
    let quote = *text.as_bytes().first()?;
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    let mut bytes = text.bytes().enumerate().skip(1).peekable();
    while let Some((index, byte)) = bytes.next() {
        if quote == b'"' && byte == b'\\' {
            bytes.next();
        } else if byte == quote {
            if quote == b'\'' && bytes.peek().is_some_and(|(_, next)| *next == quote) {
                bytes.next();
            } else {
                let tail = text[index + 1..].trim_start();
                return (tail.is_empty() || tail.starts_with('#')).then_some(index);
            }
        }
    }
    None
}

fn shell(
    job: &mut LayoutJob,
    text: &str,
    mut from: usize,
    to: usize,
    font: &FontId,
    palette: &EditorPalette,
) {
    while from < to {
        let fragment = &text[from..to];
        let first = fragment.as_bytes()[0];
        let previous = text[..from].chars().next_back();
        let (len, color) = match first {
            b'#' if previous.is_none_or(|ch| ch.is_whitespace() || ";|&()".contains(ch)) => {
                (fragment.len(), palette.muted)
            }
            b'"' | b'\'' | b'`' => (super::quoted_end(fragment, 1, false), palette.string),
            b'$' => {
                let rest = &fragment[1..];
                let length = if rest.starts_with('{') {
                    rest.find('}').map_or(0, |end| end + 1)
                } else {
                    let identifier = rest
                        .bytes()
                        .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                        .count();
                    identifier.max(usize::from(
                        rest.starts_with(['@', '#', '?', '*', '$', '!', '-']),
                    ))
                };
                (1 + length, palette.number)
            }
            b'&' | b'|' | b';' | b'>' | b'<' | b'(' | b')' => (1, palette.accent),
            _ => {
                if let Some(length) = super::identifier_len(fragment) {
                    let word = &fragment[..length];
                    let color = match word {
                        "if" | "then" | "else" | "elif" | "fi" | "for" | "in" | "do" | "done"
                        | "while" | "until" | "case" | "esac" | "function" | "select"
                        | "return" | "exit" | "export" | "set" | "unset" => palette.keyword,
                        _ => palette.text,
                    };
                    (length, color)
                } else {
                    (
                        fragment.chars().next().expect("nonempty token").len_utf8(),
                        palette.text,
                    )
                }
            }
        };
        append_color(job, from..from + len, color, font);
        from += len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SILL_EDITOR_PALETTE;

    #[test]
    fn injects_shell_keywords_and_variables_only_in_ci_script_scalars() {
        let text = concat!(
            "variables:\n  script: export NEVER\n",
            "build:\n  variables:\n    script: export LOCAL\n  script:\n    - |-\n      export FOO=$BAR\n",
            "      if test -f path; then echo done; fi\n",
            "  after_script: 'export DONE=$FOO'\n",
            "  timeout: 1h\n",
        );
        let palette = &SILL_EDITOR_PALETTE;
        let job = highlight(text, &FontId::monospace(14.0), palette);
        assert_eq!(job.text, text);
        let color = |position| {
            job.sections
                .iter()
                .find(|section| section.byte_range.contains(&position))
                .unwrap()
                .format
                .color
        };
        assert_ne!(color(text.find("export NEVER").unwrap()), palette.keyword);
        assert_ne!(color(text.find("export LOCAL").unwrap()), palette.keyword);
        assert_eq!(color(text.find("export FOO").unwrap()), palette.keyword);
        assert_eq!(color(text.find("export DONE").unwrap()), palette.keyword);
        assert_eq!(color(text.find("$BAR").unwrap()), palette.number);
        assert_eq!(color(text.find("then").unwrap()), palette.keyword);
    }
}
