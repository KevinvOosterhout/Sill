use super::{apply, line_indent, newline};
use std::ops::Range;

const MAX_TAGS: usize = 120_000;
const TABLE_SHAPE: &str = "Use a rectangular HTML table with explicitly closed rows and cells and no spanning cells or column groups.";

struct Tag<'a> {
    name: &'a str,
    span: Range<usize>,
    attrs: &'a str,
    closing: bool,
    self_closing: bool,
}

impl Tag<'_> {
    fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    fn is_one_of(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.is(name))
    }
}

struct Cell<'a> {
    name: &'a str,
    span: Range<usize>,
}

pub(super) fn insert_column(
    text: &str,
    selection: Range<usize>,
    after: bool,
) -> Result<String, String> {
    let tags = tags(text)?;
    let table = selected_table(&tags, &selection)?;
    let rows = rows(table)?;
    let width = rows.first().map_or(0, Vec::len);
    if width == 0 || !rows.iter().all(|row| row.len() == width) {
        return Err(TABLE_SHAPE.into());
    }
    let column = rows
        .iter()
        .find_map(|row| {
            row.iter().position(|cell| {
                cell.span.start <= selection.start
                    && selection.start < cell.span.end
                    && selection.end <= cell.span.end
            })
        })
        .ok_or("Place the caret inside the HTML table cell beside the new column.")?;
    let line = newline(text);
    let mut edits = Vec::with_capacity(rows.len());
    for row in rows {
        let cell = &row[column];
        let blank = format!("<{}></{}>", cell.name, cell.name);
        let indent = line_indent(text, cell.span.start);
        let (at, insertion) = if after {
            (
                cell.span.end,
                indent.map_or_else(|| blank.clone(), |indent| format!("{line}{indent}{blank}")),
            )
        } else {
            (
                cell.span.start,
                indent.map_or_else(|| blank.clone(), |indent| format!("{blank}{line}{indent}")),
            )
        };
        edits.push((at..at, insertion));
    }
    apply(text, edits)
}

fn selected_table<'a, 't>(
    tags: &'t [Tag<'a>],
    selection: &Range<usize>,
) -> Result<&'t [Tag<'a>], String> {
    let mut stack: Vec<usize> = Vec::new();
    let mut found = None;
    for (index, tag) in tags.iter().enumerate().filter(|(_, tag)| tag.is("table")) {
        if tag.closing {
            if let Some(start) = stack.pop()
                && found.is_none()
                && tags[start].span.start <= selection.start
                && selection.start < tag.span.end
                && selection.end <= tag.span.end
            {
                found = Some(start..=index);
            }
        } else if !tag.self_closing {
            stack.push(index);
        }
    }
    found
        .map(|span| &tags[span])
        .ok_or("Place the caret inside an explicitly closed HTML table.".into())
}

fn rows<'a>(table: &[Tag<'a>]) -> Result<Vec<Vec<Cell<'a>>>, String> {
    let mut all = Vec::new();
    let mut section: Option<&str> = None;
    let mut row = None;
    let mut cell: Option<&Tag<'a>> = None;
    let mut caption = false;
    for tag in &table[1..table.len() - 1] {
        if tag.is_one_of(&["table", "colgroup", "col"]) {
            return Err(TABLE_SHAPE.into());
        }
        if tag.is("caption") {
            if row.is_some() || section.is_some() || tag.self_closing || caption == !tag.closing {
                return Err(TABLE_SHAPE.into());
            }
            caption = !tag.closing;
        } else if tag.is_one_of(&["thead", "tbody", "tfoot"]) {
            if row.is_some() || caption || tag.self_closing {
                return Err(TABLE_SHAPE.into());
            }
            if tag.closing {
                if section.is_none_or(|name| !tag.is(name)) {
                    return Err(TABLE_SHAPE.into());
                }
                section = None;
            } else if section.replace(tag.name).is_some() {
                return Err(TABLE_SHAPE.into());
            }
        } else if tag.is("tr") {
            if cell.is_some() || caption || tag.self_closing {
                return Err(TABLE_SHAPE.into());
            }
            if tag.closing {
                all.push(row.take().ok_or(TABLE_SHAPE)?);
            } else if row.replace(Vec::new()).is_some() {
                return Err(TABLE_SHAPE.into());
            }
        } else if tag.is_one_of(&["td", "th"]) {
            let row = row.as_mut().ok_or(TABLE_SHAPE)?;
            if tag.self_closing {
                return Err(TABLE_SHAPE.into());
            }
            if tag.closing {
                let open = cell
                    .take()
                    .filter(|open| tag.is(open.name))
                    .ok_or(TABLE_SHAPE)?;
                row.push(Cell {
                    name: open.name,
                    span: open.span.start..tag.span.end,
                });
            } else if cell.replace(tag).is_some() || has_spans(tag.attrs)? {
                return Err(TABLE_SHAPE.into());
            }
        } else if cell.is_none() && !caption {
            return Err(TABLE_SHAPE.into());
        }
    }
    if row.is_some() || section.is_some() || caption || cell.is_some() {
        return Err(TABLE_SHAPE.into());
    }
    Ok(all)
}

fn has_spans(mut attrs: &str) -> Result<bool, String> {
    while !attrs.is_empty() {
        attrs = attrs.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
        if attrs.is_empty() || attrs == "/" {
            break;
        }
        let end = attrs
            .find(|ch: char| ch.is_ascii_whitespace() || ch == '=')
            .unwrap_or(attrs.len());
        let name = &attrs[..end];
        if name.is_empty() {
            return Err(TABLE_SHAPE.into());
        }
        if name.eq_ignore_ascii_case("rowspan") || name.eq_ignore_ascii_case("colspan") {
            return Ok(true);
        }
        attrs = attrs[end..].trim_start_matches(|ch: char| ch.is_ascii_whitespace());
        if let Some(value) = attrs.strip_prefix('=') {
            let value = value.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
            if let Some(quote) = value
                .as_bytes()
                .first()
                .filter(|&&byte| matches!(byte, b'\'' | b'"'))
            {
                let (_, after) = value[1..].split_once(*quote as char).ok_or(TABLE_SHAPE)?;
                attrs = after;
            } else {
                attrs = value
                    .find(|ch: char| ch.is_ascii_whitespace())
                    .map_or("", |end| &value[end..]);
            }
        }
    }
    Ok(false)
}

fn tags(text: &str) -> Result<Vec<Tag<'_>>, String> {
    let mut result = Vec::new();
    let mut next = 0;
    while let Some(relative) = text[next..].find('<') {
        let at = next + relative;
        let tail = &text[at..];
        if let Some(comment) = tail.strip_prefix("<!--") {
            next = at
                + 4
                + comment
                    .find("-->")
                    .ok_or("Close this HTML comment first.")?
                + 3;
            continue;
        }
        if tail.starts_with("<!") || tail.starts_with("<?") {
            next = tag_end(text, at + 2).ok_or("Close this HTML declaration first.")?;
            continue;
        }
        let closing = tail.starts_with("</");
        let start = at + if closing { 2 } else { 1 };
        if !text
            .as_bytes()
            .get(start)
            .is_some_and(u8::is_ascii_alphabetic)
        {
            next = at + 1;
            continue;
        }
        let length = text.as_bytes()[start..]
            .iter()
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b':' | b'_'))
            .count();
        let name_end = start + length;
        let end = tag_end(text, name_end).ok_or("Close each HTML tag before adding a column.")?;
        let name = &text[start..name_end];
        let attrs = &text[name_end..end - 1];
        let self_closing = attrs
            .trim_end_matches(|ch: char| ch.is_ascii_whitespace())
            .ends_with('/');
        let tag = Tag {
            name,
            span: at..end,
            attrs,
            closing,
            self_closing,
        };
        next = if !closing
            && tag.is_one_of(&[
                "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes",
            ]) {
            raw_text_end(text, end, name)
                .ok_or("Close this HTML text element before adding a column.")?
        } else if !closing && tag.is("plaintext") {
            text.len()
        } else {
            end
        };
        if result.len() >= MAX_TAGS {
            return Err("Use an HTML document containing fewer tags to add a column.".into());
        }
        result.push(tag);
    }
    Ok(result)
}

fn raw_text_end(text: &str, mut at: usize, name: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    while let Some(rel) = text.get(at..)?.find("</") {
        let start = at + rel;
        let end = start + 2 + name.len();
        if bytes
            .get(start + 2..end)
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name.as_bytes()))
            && bytes
                .get(end)
                .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/'))
        {
            return Some(start);
        }
        at = start + 2;
    }
    None
}

fn tag_end(text: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (rel, byte) in text.as_bytes()[start..].iter().copied().enumerate() {
        match (quote, byte) {
            (Some(end), found) if end == found => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'>') => return Some(start + rel + 1),
            (None, b'<') => return None,
            _ => {}
        }
    }
    None
}
