//! Fast path for local identifier edits. Delimiter and context changes use
//! the normal highlighter and structure analyzer.
use super::{
    CodeStructure, EditorPalette, FontId, LayoutJob, Syntax, append_color, changed_range,
    identifier_len,
};

pub(super) fn identifier_edit(
    syntax: Syntax,
    job: &LayoutJob,
    text: &str,
    structure: &CodeStructure,
    font: &FontId,
    palette: &EditorPalette,
) -> Option<(LayoutJob, CodeStructure)> {
    if !matches!(
        syntax,
        Syntax::Rust | Syntax::Python | Syntax::Vue | Syntax::TypeScript | Syntax::JavaScript
    ) || text.len() > 1024 * 1024
    {
        return None;
    }
    let before = &job.text;
    let (old, new) = changed_range(before, text);
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !before[old.clone()].chars().all(word) || !text[new.clone()].chars().all(word) {
        return None;
    }
    let start = before[..old.start].trim_end_matches(word).len();
    let tail = before[old.end..].trim_start_matches(word);
    let old_end = before.len() - tail.len();
    let end = text.len() - tail.len();
    let name = &text[start..end];
    let prior = &before[start..old_end];
    if name.is_empty()
        || identifier_len(name) != Some(name.len())
        || (!prior.is_empty() && identifier_len(prior) != Some(prior.len()))
        || tail.starts_with(|c: char| !c.is_ascii() || matches!(c, '$' | '#' | '"' | '\''))
    {
        return None;
    }

    // Only restart where we can prove there is no enclosing literal, comment,
    // language injection or contextual keyword affecting either token.
    let prefix = &before[..start];
    let line = prefix.rsplit('\n').next()?;
    let earlier = &prefix[..prefix.len() - line.len()];
    if !line.ends_with([' ', '\t', '(', '[', '{', ',', ':', '=', '+', '-']) && !line.is_empty() {
        return None;
    }
    if structure.inside_literal_or_comment(start)
        || prior.is_empty()
            && (!line.trim().is_empty()
                || start
                    .checked_sub(1)
                    .is_some_and(|byte| structure.inside_literal_or_comment(byte)))
    {
        return None;
    }
    match syntax {
        Syntax::Rust => {}
        Syntax::Python => {
            // The structure lexer and the f-string highlighter handle nested
            // field quotes differently. Fall back inside possible f-strings.
            if prior.is_empty()
                || prefix.as_bytes().windows(2).any(|p| {
                    matches!(p[0], b'f' | b'F' | b'r' | b'R') && matches!(p[1], b'\'' | b'"')
                })
            {
                return None;
            }
        }
        Syntax::Vue => {
            if prefix.contains(['"', '\'', '`'])
                || prefix
                    .as_bytes()
                    .windows(6)
                    .any(|s| s.eq_ignore_ascii_case(b"<style"))
                || prefix
                    .rsplit_once('<')
                    .is_some_and(|(_, s)| !s.contains('>'))
            {
                return None;
            }
        }
        Syntax::JavaScript | Syntax::TypeScript => {
            // A preceding statement boundary resets property and regexp
            // context. Only an ordinary identifier or declaration may follow.
            let left = line.trim();
            let next = tail.trim_start_matches([' ', '\t']);
            if prior.is_empty()
                || !(earlier.trim_end().is_empty() || earlier.trim_end().ends_with(';'))
                || earlier
                    .trim_end()
                    .len()
                    .checked_sub(1)
                    .is_some_and(|byte| structure.inside_literal_or_comment(byte))
                || prefix.contains('`')
                || !matches!(left, "" | "const" | "let" | "var")
                || !(next.starts_with(['=', ';', ','])
                    || next.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
                || [name, prior].iter().any(|w| {
                    matches!(
                        *w,
                        "class"
                            | "interface"
                            | "type"
                            | "enum"
                            | "implements"
                            | "extends"
                            | "if"
                            | "while"
                            | "for"
                            | "with"
                    )
                })
            {
                return None;
            }
        }
        _ => return None,
    }
    let (length, kind) = syntax.token(&text[start..]);
    if length != name.len() {
        return None;
    }
    let mut result = LayoutJob {
        text: text.to_owned(),
        wrap: job.wrap.clone(),
        sections: Vec::with_capacity(job.sections.len() + 2),
        ..Default::default()
    };
    let first = job.sections.partition_point(|s| s.byte_range.end <= start);
    result.sections.extend_from_slice(&job.sections[..first]);
    if let Some(s) = job.sections.get(first)
        && s.byte_range.start < start
    {
        let mut left = s.clone();
        left.byte_range.end = start;
        result.sections.push(left);
    }
    append_color(&mut result, start..end, kind.color(palette), font);
    let last = job
        .sections
        .partition_point(|s| s.byte_range.end <= old_end);
    let mut suffix = job.sections[last..].iter();
    if let Some(s) = suffix.next() {
        append_color(
            &mut result,
            end..end + (s.byte_range.end - old_end),
            s.format.color,
            font,
        );
    }
    result.sections.extend(suffix.map(|s| {
        let mut section = s.clone();
        section.byte_range =
            end + (s.byte_range.start - old_end)..end + (s.byte_range.end - old_end);
        section
    }));
    Some((result, structure.after_word_edit(old_end, end)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{editing::code_structure, editor::color_pairs, theme::SILL_EDITOR_PALETTE};

    #[test]
    fn fast_edits_match_complete_highlighting_and_structure() {
        let font = FontId::monospace(14.);
        let palette = SILL_EDITOR_PALETTE;
        for (syntax, source, from, to) in [
            (
                Syntax::Rust,
                "fn demo() {\n let item = f(\"λ\");\n}\n",
                "item",
                "long_name",
            ),
            (Syntax::Rust, "pub fn demo() {\n // hey\n}\n", "pub", "xpub"),
            (
                Syntax::Python,
                "def demo():\n    value = f(42)\n",
                "value",
                "v",
            ),
            (
                Syntax::Vue,
                "<template>\n<p>{{item}}</p>\n</template>",
                "item",
                "item2",
            ),
            (Syntax::Vue, "<p>{{item}}</p>\n", "<p>", "x<p>"),
            (
                Syntax::TypeScript,
                "import x from 'y';\nlet value = x();\n",
                "value",
                "abc",
            ),
            (
                Syntax::JavaScript,
                "const answer = 42;\n",
                "const",
                "xconst",
            ),
        ] {
            let full = |s: &str| {
                let structure = code_structure(syntax, s);
                let mut job = syntax.highlight(s, &font, &palette);
                color_pairs(&mut job, &structure, &palette);
                (job, structure)
            };
            let (job, structure) = full(source);
            let text = source.replacen(from, to, 1);
            let (updated, rebased) =
                identifier_edit(syntax, &job, &text, &structure, &font, &palette).unwrap();
            let (expected, analyzed) = full(&text);
            assert_eq!(rebased, analyzed);
            assert_eq!(updated, expected);
        }
    }

    #[test]
    fn contextual_edits_require_analysis() {
        let font = FontId::monospace(14.);
        let palette = SILL_EDITOR_PALETTE;
        for (syntax, source) in [
            (Syntax::Rust, "/*\nword\n*/"),
            (Syntax::Rust, "let s = r#\"\nword\n\"#;"),
            (Syntax::Python, "s = f\"{word}\""),
            (Syntax::Vue, "<style>\nword { color: red }\n</style>"),
            (Syntax::TypeScript, "const x = `\nword = y;\n`;"),
        ] {
            let job = syntax.highlight(source, &font, &palette);
            let structure = code_structure(syntax, source);
            assert!(
                identifier_edit(
                    syntax,
                    &job,
                    &source.replace("word", "other"),
                    &structure,
                    &font,
                    &palette
                )
                .is_none()
            );
        }
    }
}
