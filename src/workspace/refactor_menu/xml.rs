use super::{Inputs, Plan, Source};
use std::{ops::Range, path::Path};

mod document;
mod table;

use document::{Attribute, Element, Tree, is_qname, is_xml_char};

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    GenerateTag,
    ColumnBefore,
    ColumnAfter,
    RenameTag,
    RenameAttribute,
    DeleteTag,
    DeleteAttribute,
    AddAttribute,
    AddSubtag,
    ChangeAttributeValue,
    UnwrapTag,
    WrapTag,
    WrapTagContents,
    ConvertTagContentsToAttribute,
    ReplaceTagWithAttribute,
    ReplaceAttributeWithTag,
    MoveAttributeIn,
    MoveAttributeOut,
}

pub(super) fn available_path(action: Action, path: &Path, _selected: bool) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    let extensions: &[&str] = if matches!(action, Action::ColumnBefore | Action::ColumnAfter) {
        &["html", "htm", "xhtml"]
    } else {
        &[
            "xml", "xsd", "xsl", "xslt", "svg", "xhtml", "plist", "fxml", "rss", "atom",
        ]
    };
    extensions
        .iter()
        .any(|value| extension.eq_ignore_ascii_case(value))
}

pub(super) fn plan(action: Action, source: &Source, inputs: &Inputs) -> Result<Plan, String> {
    if !available_path(action, &source.path, !source.selection.is_empty()) {
        return Err("Open a matching XML or HTML file to use this action.".into());
    }
    let text = &source.text;
    let selected = text
        .get(source.selection.clone())
        .ok_or("The source selection is invalid.")?;
    let result = if matches!(action, Action::ColumnBefore | Action::ColumnAfter) {
        table::insert_column(
            text,
            source.selection.clone(),
            matches!(action, Action::ColumnAfter),
        )?
    } else {
        let tree = Tree::parse(text)?;
        let edits = if matches!(action, Action::GenerateTag) {
            let name = tag_name(&inputs.name)?;
            if tree.intersects_markup(&source.selection) {
                return Err(
                    "Place the caret between XML tags, or select complete content to wrap.".into(),
                );
            }
            vec![(
                source.selection.clone(),
                format!("<{name}>{selected}</{name}>"),
            )]
        } else {
            let element = tree
                .element_at(&source.selection)
                .ok_or("Place the caret inside the XML tag to change.")?;
            edit_xml(action, &tree, element, &source.selection, inputs)?
        };
        let result = apply(text, edits)?;
        if Tree::parse(&result)?.elements.is_empty() {
            return Err("An XML document must keep a root element.".into());
        }
        result
    };
    Ok(Plan {
        text: result,
        creates: Vec::new(),
    })
}

type Edit = (Range<usize>, String);

fn edit_xml(
    action: Action,
    tree: &Tree<'_>,
    element: &Element,
    selection: &Range<usize>,
    inputs: &Inputs,
) -> Result<Vec<Edit>, String> {
    let text = tree.text;
    let attribute_at_caret = || {
        let attribute = element
            .attrs
            .iter()
            .find(|attribute| {
                attribute.name.start <= selection.start
                    && selection.end <= attribute.whole.end
                    && selection.start < attribute.whole.end
            })
            .ok_or("Place the caret on the XML attribute to change.")?;
        if document::namespace_declaration(&text[attribute.name.clone()]).is_some() {
            return Err(
                "Edit namespace declarations directly so their scope can be reviewed.".to_owned(),
            );
        }
        Ok(attribute)
    };
    let simple = |span: Range<usize>, replacement: String| Ok(vec![(span, replacement)]);
    match action {
        Action::RenameTag => {
            let name = tag_name(&inputs.name)?;
            let mut edits = vec![(element.name.clone(), name.into())];
            if let Some(close_name) = &element.close_name {
                edits.push((close_name.clone(), name.into()));
            }
            Ok(edits)
        }
        Action::RenameAttribute => {
            let old = attribute_at_caret()?;
            let name = attr_name(&inputs.name)?;
            check_attribute_name(tree, element, name, Some(old))?;
            simple(old.name.clone(), name.into())
        }
        Action::DeleteTag => {
            require_parent(tree, element)?;
            simple(element.span.clone(), String::new())
        }
        Action::DeleteAttribute => simple(attribute_at_caret()?.whole.clone(), String::new()),
        Action::AddAttribute => {
            let name = attr_name(&inputs.name)?;
            check_attribute_name(tree, element, name, None)?;
            Ok(vec![insert_attribute(
                element,
                format!("{name}=\"{}\"", attr_value(&inputs.details)?),
            )])
        }
        Action::AddSubtag => {
            let name = tag_name(&inputs.name)?;
            Ok(vec![insert_subtag(tree, element, &format!("<{name}/>"))])
        }
        Action::ChangeAttributeValue => {
            let old = attribute_at_caret()?;
            simple(old.value.clone(), attr_value(&inputs.name)?)
        }
        Action::UnwrapTag => {
            if !element.attrs.is_empty() {
                return Err("Move or remove the wrapper's attributes before unwrapping it.".into());
            }
            if element.close_name.is_none() {
                require_parent(tree, element)?;
            }
            simple(element.span.clone(), text[element.contents()].into())
        }
        Action::WrapTag => {
            let name = tag_name(&inputs.name)?;
            simple(
                element.span.clone(),
                format!("<{name}>{}</{name}>", &text[element.span.clone()]),
            )
        }
        Action::WrapTagContents => {
            let name = tag_name(&inputs.name)?;
            let wrapped = format!("<{name}>{}</{name}>", &text[element.contents()]);
            let edit = if element.close_name.is_some() {
                (element.contents(), wrapped)
            } else {
                insert_subtag(tree, element, &wrapped)
            };
            Ok(vec![edit])
        }
        Action::ConvertTagContentsToAttribute => {
            let name = attr_name(&inputs.name)?;
            check_attribute_name(tree, element, name, None)?;
            let value = readable_tag_contents(tree, element)?;
            let attribute =
                insert_attribute(element, format!("{name}=\"{}\"", attr_value(&value)?));
            if element.close_name.is_none() {
                Ok(vec![attribute])
            } else {
                Ok(vec![
                    attribute,
                    (element.open.end - 1..element.span.end, "/>".into()),
                ])
            }
        }
        Action::ReplaceTagWithAttribute => {
            let parent = require_parent(tree, element)?;
            if !element.attrs.is_empty() {
                return Err("Move or remove the tag's attributes before replacing it.".into());
            }
            let name = attr_name(&inputs.name)?;
            check_attribute_name(tree, parent, name, None)?;
            let value = readable_tag_contents(tree, element)?;
            Ok(vec![
                insert_attribute(parent, format!("{name}=\"{}\"", attr_value(&value)?)),
                (element.span.clone(), String::new()),
            ])
        }
        Action::ReplaceAttributeWithTag => {
            let name = tag_name(&inputs.name)?;
            let attribute = attribute_at_caret()?;
            let value = document::decode_attribute(&text[attribute.value.clone()])?;
            let escaped = quick_xml::escape::partial_escape(&value).replace('\r', "&#xD;");
            Ok(vec![
                (attribute.whole.clone(), String::new()),
                insert_subtag(tree, element, &format!("<{name}>{escaped}</{name}>")),
            ])
        }
        Action::MoveAttributeIn => {
            let name = tag_name(&inputs.name)?;
            let attribute = attribute_at_caret()?;
            let mut children = element
                .children
                .iter()
                .map(|&index| &tree.elements[index])
                .filter(|child| &text[child.name.clone()] == name);
            let first = children.next();
            if children.next().is_some() {
                return Err(
                    "Choose a uniquely named direct child tag to receive this attribute.".into(),
                );
            }
            let moved = if let Some(child) = first {
                move_attribute(tree, element, child, attribute)?
            } else {
                let raw = text[attribute.name.start..attribute.whole.end].to_owned();
                insert_subtag(tree, element, &format!("<{name} {raw}/>"))
            };
            Ok(vec![(attribute.whole.clone(), String::new()), moved])
        }
        Action::MoveAttributeOut => {
            let parent = require_parent(tree, element)?;
            let attribute = attribute_at_caret()?;
            Ok(vec![
                (attribute.whole.clone(), String::new()),
                move_attribute(tree, element, parent, attribute)?,
            ])
        }
        Action::GenerateTag | Action::ColumnBefore | Action::ColumnAfter => {
            Err("This action requires an XML selection or HTML table cell.".into())
        }
    }
}

fn require_parent<'a>(tree: &'a Tree<'_>, element: &Element) -> Result<&'a Element, String> {
    element
        .parent
        .map(|index| &tree.elements[index])
        .ok_or_else(|| "Choose a non-root XML tag for this action.".into())
}

fn readable_tag_contents(tree: &Tree<'_>, element: &Element) -> Result<String, String> {
    if !element.children.is_empty() {
        return Err("Choose a tag with text content only.".into());
    }
    document::decode_text(&tree.text[element.contents()])
}

fn tag_name(input: &str) -> Result<&str, String> {
    let name = input.trim();
    if name.len() > 200 || !is_qname(name) || name.starts_with("xmlns:") {
        return Err("Enter a valid XML tag name.".into());
    }
    Ok(name)
}

fn attr_name(input: &str) -> Result<&str, String> {
    let name = tag_name(input).map_err(|_| "Enter a valid XML attribute name.")?;
    if document::namespace_declaration(name).is_some() {
        return Err("Edit namespace declarations directly so their scope can be reviewed.".into());
    }
    Ok(name)
}

fn attr_value(value: &str) -> Result<String, String> {
    if !value.chars().all(is_xml_char) {
        return Err("Enter a value made of legal XML characters.".into());
    }
    Ok(quick_xml::escape::escape(value)
        .replace('\t', "&#x9;")
        .replace('\r', "&#xD;")
        .replace('\n', "&#xA;"))
}

fn check_attribute_name(
    tree: &Tree<'_>,
    element: &Element,
    name: &str,
    skip: Option<&Attribute>,
) -> Result<(), String> {
    let wanted = tree.attribute_identity(element, name)?;
    for attr in &element.attrs {
        let found = &tree.text[attr.name.clone()];
        if skip.is_some_and(|other| other.name == attr.name)
            || document::namespace_declaration(found).is_some()
        {
            continue;
        }
        if tree.attribute_identity(element, found)? == wanted {
            return Err(format!(
                "The receiving tag already has an attribute named {name}."
            ));
        }
    }
    Ok(())
}

fn insert_attribute(element: &Element, attribute: String) -> Edit {
    let at = element
        .attrs
        .last()
        .map_or(element.name.end, |old| old.whole.end);
    (at..at, format!(" {attribute}"))
}

fn move_attribute(
    tree: &Tree<'_>,
    origin: &Element,
    destination: &Element,
    attribute: &Attribute,
) -> Result<Edit, String> {
    let name = &tree.text[attribute.name.clone()];
    let original = tree.attribute_identity(origin, name)?;
    if tree.attribute_identity(destination, name)? != original {
        return Err("The attribute binds to a different namespace on the receiving tag.".into());
    }
    check_attribute_name(tree, destination, name, None)?;
    Ok(insert_attribute(
        destination,
        tree.text[attribute.name.start..attribute.whole.end].into(),
    ))
}

fn insert_subtag(tree: &Tree<'_>, element: &Element, xml: &str) -> Edit {
    let text = tree.text;
    let name = &text[element.name.clone()];
    if element.close_name.is_none() {
        let slash = element.open.end - 2;
        return (slash..element.open.end, format!(">{xml}</{name}>"));
    }
    let at = element.contents().end;
    let parent_indent = line_indent(text, element.open.start).unwrap_or_default();
    if let Some(close_indent) = line_indent(text, at)
        && text[..at].contains('\n')
        && close_indent == parent_indent
    {
        let actual_indent = element
            .children
            .iter()
            .filter_map(|&index| line_indent(text, tree.elements[index].open.start))
            .find(|indent| indent.len() > parent_indent.len());
        let fallback = format!("{parent_indent}  ");
        let indent = actual_indent.unwrap_or(&fallback);
        let line = newline(text);
        return (
            at - close_indent.len()..at,
            format!("{indent}{xml}{line}{close_indent}"),
        );
    }
    (at..at, xml.into())
}

fn apply(text: &str, mut edits: Vec<Edit>) -> Result<String, String> {
    edits.sort_by_key(|(span, _)| (span.start, span.end));
    let mut previous_end = 0;
    let mut result = String::new();
    for (span, replacement) in edits {
        if span.start < previous_end || text.get(span.clone()).is_none() {
            return Err("The proposed source edits overlap or cross a character boundary.".into());
        }
        result.push_str(&text[previous_end..span.start]);
        result.push_str(&replacement);
        previous_end = span.end;
    }
    result.push_str(&text[previous_end..]);
    Ok(result)
}

fn line_indent(text: &str, at: usize) -> Option<&str> {
    let prefix = text[..at].rsplit('\n').next().unwrap_or_default();
    prefix
        .bytes()
        .all(|byte| matches!(byte, b' ' | b'\t'))
        .then_some(prefix)
}

fn newline(text: &str) -> &str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

#[cfg(test)]
mod tests;
