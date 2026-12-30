use super::{EditorPalette, FontId, LayoutJob, Syntax, css};

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    text: &str,
    font: &FontId,
    palette: &EditorPalette,
) {
    let mut rest = text;
    let mut vue_start = 0;
    let mut templates = 0usize;

    while let Some(next) = rest.find(['<', '{']) {
        rest = &rest[next..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = after(comment, "-->");
            continue;
        }
        if let Some(cdata) = rest.strip_prefix("<![CDATA[") {
            rest = after(cdata, "]]>");
            continue;
        }
        if templates > 0
            && let Some(expression) = rest.strip_prefix("{{")
        {
            rest = after(expression, "}}");
            continue;
        }
        let Some(tag) = rest.strip_prefix('<') else {
            rest = &rest[1..];
            continue;
        };
        if let Some(close) = tag.strip_prefix('/') {
            let (name, tail) = tag_name(close);
            if name.eq_ignore_ascii_case("template")
                && let Some(next) = trim_space(tail).strip_prefix('>')
            {
                templates = templates.saturating_sub(1);
                rest = next;
                continue;
            }
        }
        if !tag.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
            rest = tag;
            continue;
        }
        let (name, attributes) = tag_name(tag);
        let Some((lang, self_closing, body)) = read_attributes(attributes) else {
            break;
        };
        let tag_start = text.len() - rest.len();
        rest = body;
        if self_closing {
            continue;
        }
        let root = templates == 0;
        if name.eq_ignore_ascii_case("template")
            && (!root
                || lang.is_none_or(|lang| lang.is_empty() || lang.eq_ignore_ascii_case("html")))
        {
            templates += 1;
        } else if root
            || ["script", "style", "title", "textarea"]
                .iter()
                .any(|tag| name.eq_ignore_ascii_case(tag))
        {
            // SFC root blocks other than HTML templates have raw text bodies.
            let (content, next) = raw_body(body, name);
            if root
                && name.eq_ignore_ascii_case("style")
                && lang.is_none_or(|lang| lang.is_empty() || lang.eq_ignore_ascii_case("css"))
            {
                let body_start = text.len() - body.len();
                Syntax::Vue.append_tokens(
                    job,
                    &text[vue_start..tag_start],
                    vue_start,
                    font,
                    palette,
                );
                Syntax::Vue.append_tokens(
                    job,
                    &text[tag_start..body_start],
                    tag_start,
                    font,
                    palette,
                );
                css::append_highlight(job, content, body_start, font, palette);
                vue_start = body_start + content.len();
            }
            rest = next;
        }
    }
    Syntax::Vue.append_tokens(job, &text[vue_start..], vue_start, font, palette);
}

fn after<'a>(text: &'a str, delimiter: &str) -> &'a str {
    text.split_once(delimiter).map_or("", |(_, suffix)| suffix)
}

fn tag_name(text: &str) -> (&str, &str) {
    text.split_at(
        text.find(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '/' | '>' | '<'))
            .unwrap_or(text.len()),
    )
}

fn trim_space(text: &str) -> &str {
    text.trim_start_matches(|ch: char| ch.is_ascii_whitespace())
}

fn read_attributes(mut text: &str) -> Option<(Option<&str>, bool, &str)> {
    let mut lang = None;
    loop {
        text = trim_space(text);
        if let Some(tail) = text.strip_prefix('>') {
            return Some((lang, false, tail));
        }
        if let Some(tail) = text.strip_prefix("/>") {
            return Some((lang, true, tail));
        }
        if text.starts_with('<') {
            return Some((lang, true, text));
        }
        if text.is_empty() {
            return None;
        }
        let end = text
            .find(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '=' | '/' | '>' | '<'))
            .unwrap_or(text.len());
        if end == 0 {
            text = &text[1..];
            continue;
        }
        let (name, tail) = text.split_at(end);
        text = trim_space(tail);
        if let Some(value) = text.strip_prefix('=') {
            let value = trim_space(value);
            let (value, tail) = if let Some(quote) = value
                .as_bytes()
                .first()
                .filter(|&&byte| matches!(byte, b'\'' | b'"'))
            {
                value[1..].split_once(char::from(*quote))?
            } else {
                value.split_at(
                    value
                        .find(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '>' | '<'))
                        .unwrap_or(value.len()),
                )
            };
            if lang.is_none() && name.eq_ignore_ascii_case("lang") {
                lang = Some(value);
            }
            text = tail;
        }
    }
}

fn raw_body<'a>(text: &'a str, name: &str) -> (&'a str, &'a str) {
    for (start, _) in text.match_indices("</") {
        let (closing, tail) = tag_name(&text[start + 2..]);
        if closing.eq_ignore_ascii_case(name)
            && let Some(next) = trim_space(tail).strip_prefix('>')
        {
            return (&text[..start], next);
        }
    }
    (text, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{editor::TokenKind, theme::SILL_EDITOR_PALETTE};

    #[test]
    fn highlights_only_root_css_bodies_in_a_mixed_vue_document() {
        let text = concat!(
            "<!-- <style>.commented { color: red; }</style> -->\r\n",
            "<template><template #content>{{ '<template>' }}</template>",
            "<div title='<style>.attribute</style>' /></template>\r\n",
            "<script setup>const sample = '<style>.script</style>';</script>\r\n",
            "<docs><style>.example { color: red; }</style></docs>\r\n",
            "<style src=\"./external.css\" />",
            "<style lang=scss>.sass { color: $accent; }</style>",
            "<style scoped data-label=\"a > b\">\r\n",
            "  @media (width > 30em) { .café :deep(.child) { color: v-bind(accent); } }\r\n",
            "  /* </styleguide> */ .url { background: url(https://example.test/a.svg); }\r\n",
            "</style >\r\n",
            "<style module\r\n lang = 'css'>.module { --accent: #abc; }</style>",
            "<script>export default {}</script>",
        );
        let palette = &SILL_EDITOR_PALETTE;
        let job = Syntax::Vue.highlight(text, &FontId::monospace(14.0), palette);
        assert_eq!(job.text, text);
        assert_eq!(
            job.sections
                .iter()
                .map(|section| &text[section.byte_range.clone()])
                .collect::<String>(),
            text
        );
        for (needle, kind) in [
            (".commented", TokenKind::Comment),
            (".script", TokenKind::String),
            (".example", TokenKind::Text),
            (".sass", TokenKind::Text),
            ("@media", TokenKind::Keyword),
            (".café", TokenKind::Type),
            ("deep(", TokenKind::Function),
            ("v-bind(", TokenKind::Function),
            ("</styleguide>", TokenKind::Comment),
            ("url(https://", TokenKind::String),
            ("</style >", TokenKind::Keyword),
            (".module", TokenKind::Type),
            ("--accent:", TokenKind::Key),
            ("#abc", TokenKind::Number),
            ("export default", TokenKind::Keyword),
        ] {
            let byte = text.find(needle).unwrap();
            let section = job
                .sections
                .iter()
                .find(|section| section.byte_range.contains(&byte));
            assert_eq!(
                section.unwrap().format.color,
                kind.color(palette),
                "{needle}"
            );
        }
    }
}
