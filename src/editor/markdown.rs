use super::{Color32, EditorPalette, FontId, LayoutJob, append_color};
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::ops::Range;

pub(super) fn append_highlight(
    job: &mut LayoutJob,
    text: &str,
    font: &FontId,
    palette: &EditorPalette,
) {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(text, options);
    let mut definitions: Vec<_> = parser
        .reference_definitions()
        .iter()
        .map(|(_, definition)| definition.span.clone())
        .collect();
    definitions.sort_unstable_by_key(|range| range.start);
    let mut definitions = definitions.into_iter().peekable();
    let mut events = parser
        .into_offset_iter()
        .filter_map(|(event, range)| highlight_range(text, event, range, palette))
        .peekable();
    let ranges = std::iter::from_fn(|| {
        if definitions.peek().is_some_and(|definition| {
            events
                .peek()
                .is_none_or(|(range, _)| definition.start < range.start)
        }) {
            definitions.next().map(|range| (range, palette.function))
        } else {
            events.next()
        }
    });

    // Parser ranges are in source order, with outer constructs before their children.
    // Restore the outer color at the end of each nested range.
    let mut scopes = Vec::<(usize, Color32)>::new();
    let mut position = 0;
    let mut append_to = |end, color| {
        if position < end {
            append_color(job, position..end, color, font);
            position = end;
        }
    };
    for (range, color) in ranges.chain(std::iter::once((text.len()..text.len(), palette.text))) {
        while let Some(&(end, color)) = scopes.last() {
            if end > range.start {
                break;
            }
            append_to(end, color);
            scopes.pop();
        }
        append_to(
            range.start,
            scopes.last().map_or(palette.text, |&(_, color)| color),
        );
        if !range.is_empty() {
            scopes.push((range.end, color));
        }
    }
}

fn highlight_range(
    text: &str,
    event: Event<'_>,
    mut range: Range<usize>,
    palette: &EditorPalette,
) -> Option<(Range<usize>, Color32)> {
    let color = match event {
        Event::Start(Tag::Heading { .. }) => palette.keyword,
        Event::Start(Tag::Emphasis | Tag::Strong) => palette.number,
        Event::Start(Tag::Strikethrough | Tag::BlockQuote(_)) => palette.muted,
        Event::Start(Tag::Link { .. } | Tag::Image { .. }) => palette.function,
        Event::Start(Tag::CodeBlock(_)) | Event::Code(_) => palette.string,
        Event::Start(Tag::Table(_)) | Event::Rule | Event::TaskListMarker(_) => palette.accent,
        Event::Start(Tag::TableCell) => palette.text,
        Event::Start(Tag::Item) => {
            let item = text[range.clone()].trim_start_matches([' ', '\t']);
            let start = range.end - item.len();
            let digits = item.bytes().take_while(u8::is_ascii_digit).count();
            range = start..start + (digits + 1).min(item.len());
            palette.accent
        }
        Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_)
            if text[range.clone()]
                .trim_start_matches([' ', '\t'])
                .starts_with("<!--") =>
        {
            palette.comment
        }
        _ => return None,
    };
    Some((range, color))
}
