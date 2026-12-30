use quick_xml::{
    Reader, XmlVersion,
    events::{Event, attributes::Attribute as XmlAttribute},
    name::{QName, ResolveResult},
    reader::NsReader,
};
use std::{collections::HashSet, ops::Range};

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
const MAX_ELEMENTS: usize = 60_000;
const MAX_DEPTH: usize = 512;
const MAX_MARKUP_SPANS: usize = 200_000;
const XML_LIMIT: &str = "Use an XML document with fewer tags, entities, or levels of nesting.";

pub(super) struct Tree<'a> {
    pub(super) text: &'a str,
    pub(super) elements: Vec<Element>,
    markup: Vec<Range<usize>>,
}

pub(super) struct Element {
    pub(super) span: Range<usize>,
    pub(super) open: Range<usize>,
    pub(super) name: Range<usize>,
    pub(super) close_name: Option<Range<usize>>,
    pub(super) attrs: Vec<Attribute>,
    pub(super) parent: Option<usize>,
    pub(super) children: Vec<usize>,
}

pub(super) struct Attribute {
    pub(super) whole: Range<usize>,
    pub(super) name: Range<usize>,
    pub(super) value: Range<usize>,
}

impl Element {
    pub(super) fn contents(&self) -> Range<usize> {
        self.open.end
            ..self
                .close_name
                .as_ref()
                .map_or(self.open.end, |close| close.start - 2)
    }
}

impl<'a> Tree<'a> {
    pub(super) fn parse(text: &'a str) -> Result<Self, String> {
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        if !body.chars().all(is_xml_char) {
            return Err("The XML source contains an illegal character.".into());
        }
        let offset = text.len() - body.len();
        let mut reader = NsReader::from_str(body);
        reader.config_mut().check_comments = true;
        let mut elements: Vec<Element> = Vec::new();
        let mut markup = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut doctype = None;
        loop {
            let at = reader.buffer_position() as usize + offset;
            let event = reader.read_event().map_err(parse_error)?;
            let end = reader.buffer_position() as usize + offset;
            if !matches!(event, Event::Text(_) | Event::Eof) {
                if markup.len() >= MAX_MARKUP_SPANS {
                    return Err(XML_LIMIT.into());
                }
                markup.push(at..end);
            }
            match event {
                Event::Start(ref value) | Event::Empty(ref value) => {
                    if elements.len() >= MAX_ELEMENTS || stack.len() >= MAX_DEPTH {
                        return Err(XML_LIMIT.into());
                    }
                    let name = at + 1..at + 1 + value.name().as_ref().len();
                    let raw_name = &text[name.clone()];
                    if !is_qname(raw_name)
                        || matches!(
                            reader.resolver().resolve_element(value.name()).0,
                            ResolveResult::Unknown(_)
                        )
                    {
                        return Err(
                            "The XML source contains an invalid tag name or namespace.".into()
                        );
                    }
                    if stack.is_empty() {
                        if !elements.is_empty() {
                            return Err("The XML document must have only one root element.".into());
                        }
                        if doctype.is_some_and(|expected| expected != raw_name) {
                            return Err(
                                "The root element must match the name in the DOCTYPE declaration."
                                    .into(),
                            );
                        }
                    }
                    let empty = matches!(event, Event::Empty(_));
                    let delimiter = end - if empty { 2 } else { 1 };
                    let attrs = scan_attributes(text, name.end..delimiter)?;
                    let mut expanded = HashSet::new();
                    for attribute in &attrs {
                        let name = &text[attribute.name.clone()];
                        let value = &text[attribute.value.clone()];
                        if !is_qname(name)
                            || value.contains('<')
                            || !valid_references(value, doctype.is_some())
                        {
                            return Err("The XML source contains an invalid attribute.".into());
                        }
                        let key = if namespace_declaration(name).is_some() {
                            (None, name.as_bytes())
                        } else {
                            let (namespace, local_name) =
                                reader.resolver().resolve_attribute(QName(name.as_bytes()));
                            let namespace = match namespace {
                                ResolveResult::Unbound => None,
                                ResolveResult::Bound(value) => Some(value.into_inner()),
                                ResolveResult::Unknown(_) => {
                                    return Err(
                                        "The XML source contains an unbound attribute namespace."
                                            .into(),
                                    );
                                }
                            };
                            (namespace, local_name.into_inner())
                        };
                        if !expanded.insert(key) {
                            return Err(
                                "The XML source declares an attribute twice on the same tag."
                                    .into(),
                            );
                        }
                    }
                    let index = elements.len();
                    let parent = stack.last().copied();
                    elements.push(Element {
                        span: at..end,
                        open: at..end,
                        name,
                        close_name: None,
                        attrs,
                        parent,
                        children: Vec::new(),
                    });
                    if let Some(parent) = parent {
                        elements[parent].children.push(index);
                    }
                    if !empty {
                        stack.push(index);
                    }
                }
                Event::End(name) => {
                    let index = stack
                        .pop()
                        .ok_or("The XML source has an unmatched closing tag.")?;
                    let lexeme = name.name();
                    let range = at + 2..at + 2 + lexeme.as_ref().len();
                    elements[index].close_name = Some(range);
                    elements[index].span.end = end;
                }
                Event::Decl(value) => {
                    if at != offset || value.version().map_err(parse_error)?.as_ref() != b"1.0" {
                        return Err(
                            "Use a well-formed XML 1.0 declaration at the beginning of the file."
                                .into(),
                        );
                    }
                }
                Event::DocType(_) => {
                    if doctype.is_some() || !elements.is_empty() {
                        return Err("Place a single DOCTYPE before the root element.".into());
                    }
                    let expected = text[at + "<!DOCTYPE".len()..end - 1]
                        .trim_start_matches(xml_whitespace)
                        .split(|c| xml_whitespace(c) || c == '[')
                        .next()
                        .filter(|name| is_qname(name))
                        .ok_or("The XML document has an invalid DOCTYPE.")?;
                    doctype = Some(expected);
                }
                Event::Text(_) if stack.is_empty() => {
                    if !text[at..end].chars().all(xml_whitespace) {
                        return Err("Keep XML text inside the root element.".into());
                    }
                }
                Event::Text(_) => {
                    if text[at..end].contains("]]>") {
                        return Err("Escape the closing CDATA sequence in XML text.".into());
                    }
                }
                Event::GeneralRef(_) => {
                    if stack.is_empty() || !valid_references(&text[at..end], doctype.is_some()) {
                        return Err("The XML document contains an invalid entity reference.".into());
                    }
                }
                Event::CData(_) if stack.is_empty() => {
                    return Err("Keep CDATA inside the XML root element.".into());
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if !stack.is_empty() {
            return Err("Close each XML element before refactoring.".into());
        }
        Ok(Self {
            text,
            elements,
            markup,
        })
    }

    pub(super) fn element_at(&self, selection: &Range<usize>) -> Option<&Element> {
        self.elements.iter().rev().find(|element| {
            element.span.start <= selection.start
                && selection.start < element.span.end
                && selection.end <= element.span.end
        })
    }

    pub(super) fn intersects_markup(&self, selection: &Range<usize>) -> bool {
        self.markup.iter().any(|span| {
            let inside = |point| span.start < point && point < span.end;
            inside(selection.start) || inside(selection.end)
        })
    }

    pub(super) fn attribute_identity(
        &self,
        element: &Element,
        name: &str,
    ) -> Result<(Option<String>, String), String> {
        let Some((prefix, local)) = name.split_once(':') else {
            return Ok((None, name.to_owned()));
        };
        if prefix == "xml" {
            return Ok((Some(XML_NAMESPACE.into()), local.into()));
        }
        let mut cursor = Some(element);
        while let Some(node) = cursor {
            if let Some(namespace) = node
                .attrs
                .iter()
                .find(|attr| namespace_declaration(&self.text[attr.name.clone()]) == Some(prefix))
            {
                let namespace = decode_attribute(&self.text[namespace.value.clone()])?;
                if !namespace.is_empty() {
                    return Ok((Some(namespace), local.into()));
                }
                break;
            }
            cursor = node.parent.map(|index| &self.elements[index]);
        }
        Err(format!(
            "Declare the XML namespace prefix {prefix} on this tag or a parent."
        ))
    }
}

fn scan_attributes(text: &str, span: Range<usize>) -> Result<Vec<Attribute>, String> {
    let bytes = text.as_bytes();
    let mut at = span.start;
    let mut attrs = Vec::new();
    while at < span.end {
        let leading = at;
        at = skip_space(bytes, at, span.end);
        if at == span.end {
            break;
        }
        if at == leading {
            return Err("Separate attributes in the XML start tag with whitespace.".into());
        }
        let start = at;
        while at < span.end && !is_xml_whitespace_byte(bytes[at]) && bytes[at] != b'=' {
            at += 1;
        }
        let name = start..at;
        at = skip_space(bytes, at, span.end);
        if bytes.get(at) != Some(&b'=') || at >= span.end {
            return Err("Give every XML attribute a quoted value.".into());
        }
        at = skip_space(bytes, at + 1, span.end);
        let quote = bytes
            .get(at)
            .copied()
            .filter(|quote| matches!(*quote, b'\'' | b'"'))
            .ok_or("Give every XML attribute a quoted value.")?;
        let value_start = at + 1;
        let value_end = bytes
            .get(value_start..span.end)
            .and_then(|value| value.iter().position(|byte| *byte == quote))
            .map(|index| value_start + index)
            .ok_or("Close the XML attribute value.")?;
        at = value_end + 1;
        attrs.push(Attribute {
            whole: leading..at,
            name,
            value: value_start..value_end,
        });
    }
    Ok(attrs)
}

pub(super) fn decode_attribute(raw: &str) -> Result<String, String> {
    let attribute = XmlAttribute {
        key: QName(b"value"),
        value: raw.as_bytes().into(),
    };
    attribute
        .normalized_value(XmlVersion::Implicit1_0)
        .map(|value| value.into_owned())
        .map_err(|error| format!("Couldn’t read this XML attribute value. {error}"))
}

pub(super) fn decode_text(raw: &str) -> Result<String, String> {
    let mut reader = Reader::from_str(raw);
    let mut text = String::new();
    loop {
        match reader.read_event().map_err(parse_error)? {
            Event::Text(value) => text.push_str(&value.xml10_content().map_err(parse_error)?),
            Event::CData(value) => text.push_str(&value.xml10_content().map_err(parse_error)?),
            Event::GeneralRef(reference) => {
                let name = reference.decode().map_err(parse_error)?;
                text.push_str(
                    &quick_xml::escape::unescape(&format!("&{name};")).map_err(parse_error)?,
                );
            }
            Event::Eof => return Ok(text),
            _ => {
                return Err(
                    "Choose text content without child tags, comments, or processing instructions."
                        .into(),
                );
            }
        }
    }
}

fn valid_references(mut value: &str, dtd: bool) -> bool {
    while let Some((_, name)) = value.split_once('&') {
        let Some((name, tail)) = name.split_once(';') else {
            return false;
        };
        if name.starts_with('#') {
            if !quick_xml::escape::unescape(&format!("&{name};"))
                .is_ok_and(|character| character.chars().all(is_xml_char))
            {
                return false;
            }
        } else if !matches!(name, "amp" | "apos" | "gt" | "lt" | "quot")
            && (!dtd || !is_xml_name(name))
        {
            return false;
        }
        value = tail;
    }
    true
}

pub(super) fn namespace_declaration(name: &str) -> Option<&str> {
    if name == "xmlns" {
        Some("")
    } else {
        name.strip_prefix("xmlns:")
    }
}

pub(super) fn is_qname(name: &str) -> bool {
    let mut parts = name.split(':');
    let valid = parts.next().is_some_and(is_xml_name) && parts.next().is_none_or(is_xml_name);
    valid && parts.next().is_none()
}

fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(name_start) && chars.all(|ch| {
        name_start(ch) || matches!(ch, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}')
    })
}

fn name_start(ch: char) -> bool {
    matches!(
        ch,
        'a'..='z' | 'A'..='Z' | '_' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}'
            | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
            | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}'
            | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}'
    )
}

pub(super) fn is_xml_char(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn xml_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n')
}

fn is_xml_whitespace_byte(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn skip_space(bytes: &[u8], start: usize, end: usize) -> usize {
    start
        + bytes[start..end]
            .iter()
            .take_while(|byte| is_xml_whitespace_byte(**byte))
            .count()
}

fn parse_error(error: impl std::fmt::Display) -> String {
    format!("Fix the XML source before applying this change. {error}")
}
