use super::*;
use std::path::PathBuf;

fn run(
    action: Action,
    extension: &str,
    input: &str,
    name: &str,
    details: &str,
) -> Result<String, String> {
    let (before, tail) = input.split_once('¦').expect("caret marker");
    let (selected, after) = tail.split_once('¦').unwrap_or(("", tail));
    let source = Source {
        root: PathBuf::from("/project"),
        path: PathBuf::from(format!("/project/source.{extension}")),
        text: format!("{before}{selected}{after}"),
        selection: before.len()..before.len() + selected.len(),
    };
    plan(
        action,
        &source,
        &Inputs {
            name: name.into(),
            details: details.into(),
        },
    )
    .map(|plan| plan.text)
}

#[test]
fn generation_and_tag_refactors_use_exact_source_ranges() {
    for (action, input, name, result) in [
        (
            Action::GenerateTag,
            "<root>¦</root>",
            "new",
            "<root><new></new></root>",
        ),
        (
            Action::GenerateTag,
            "<?xml version='1.0'?>\n¦",
            "new",
            "<?xml version='1.0'?>\n<new></new>",
        ),
        (
            Action::GenerateTag,
            "<root>¦<a /> &amp; text¦</root>",
            "new",
            "<root><new><a /> &amp; text</new></root>",
        ),
        (
            Action::RenameTag,
            "<root>é<o¦ld attr='>'>child</old></root>",
            "новый",
            "<root>é<новый attr='>'>child</новый></root>",
        ),
        (
            Action::RenameTag,
            "<root><a></¦a></root>",
            "b",
            "<root><b></b></root>",
        ),
        (
            Action::DeleteTag,
            "<root>first<¦old><child/></old>last</root>",
            "",
            "<root>firstlast</root>",
        ),
        (
            Action::AddSubtag,
            "<ro¦ot id='1' />",
            "sub",
            "<root id='1' ><sub/></root>",
        ),
        (
            Action::AddSubtag,
            "<ro¦ot>\r\n  <one />\r\n</root>",
            "two",
            "<root>\r\n  <one />\r\n  <two/>\r\n</root>",
        ),
        (
            Action::UnwrapTag,
            "<root><w¦rap><x /> text</wrap></root>",
            "",
            "<root><x /> text</root>",
        ),
        (
            Action::WrapTag,
            "<root><x¦ /></root>",
            "wrap",
            "<root><wrap><x /></wrap></root>",
        ),
        (
            Action::WrapTagContents,
            "<root><x¦><!--a-->text</x></root>",
            "wrap",
            "<root><x><wrap><!--a-->text</wrap></x></root>",
        ),
        (
            Action::WrapTagContents,
            "<root><x¦/></root>",
            "wrap",
            "<root><x><wrap></wrap></x></root>",
        ),
    ] {
        assert_eq!(
            run(action, "xml", input, name, "").unwrap(),
            result,
            "{input}"
        );
    }
}

#[test]
fn attribute_edits_keep_surrounding_whitespace_quotes_and_entities() {
    for (action, input, name, details, result) in [
        (
            Action::AddAttribute,
            "<ro¦ot />",
            "blank",
            "",
            "<root blank=\"\" />",
        ),
        (
            Action::AddAttribute,
            "<ro¦ot a='v' />",
            "new",
            " &<\"' ",
            "<root a='v' new=\" &amp;&lt;&quot;&apos; \" />",
        ),
        (
            Action::RenameAttribute,
            "<root flag=¦'v' />",
            "id",
            "",
            "<root id='v' />",
        ),
        (
            Action::DeleteAttribute,
            "<root first='x'\n  fla¦g='v' last='y' />",
            "",
            "",
            "<root first='x' last='y' />",
        ),
        (
            Action::ChangeAttributeValue,
            "<root flag='¦v' />",
            "",
            "",
            "<root flag='' />",
        ),
        (
            Action::ChangeAttributeValue,
            "<root flag='¦v' />",
            "'\t\n\r",
            "",
            "<root flag='&apos;&#x9;&#xA;&#xD;' />",
        ),
        (
            Action::MoveAttributeIn,
            "<root fl¦ag = 'v'><child /></root>",
            "child",
            "",
            "<root><child flag = 'v' /></root>",
        ),
        (
            Action::MoveAttributeIn,
            "<root f¦lag='v'/>",
            "child",
            "",
            "<root><child flag='v'/></root>",
        ),
        (
            Action::MoveAttributeOut,
            "<root first='x'><child fl¦ag='v' /></root>",
            "",
            "",
            "<root first='x' flag='v'><child /></root>",
        ),
    ] {
        assert_eq!(
            run(action, "xml", input, name, details).unwrap(),
            result,
            "{input}"
        );
    }
}

#[test]
fn attribute_tag_conversions_preserve_values_across_xml_escaping_rules() {
    for (action, input, name, result) in [
        (
            Action::ConvertTagContentsToAttribute,
            "<root><x¦ key='y'>hé\n&amp;<![CDATA[<]]>&#xD;</x></root>",
            "value",
            "<root><x key='y' value=\"hé&#xA;&amp;&lt;&#xD;\"/></root>",
        ),
        (
            Action::ReplaceTagWithAttribute,
            "<root><x¦>a&amp;\t</x></root>",
            "value",
            "<root value=\"a&amp;&#x9;\"></root>",
        ),
        (
            Action::ReplaceAttributeWithTag,
            "<root val¦ue='a&amp;\t&#xD;' />",
            "x",
            "<root ><x>a&amp; &#xD;</x></root>",
        ),
    ] {
        assert_eq!(
            run(action, "xml", input, name, "").unwrap(),
            result,
            "{input}"
        );
    }
}

#[test]
fn xml_refuses_unbound_names_ambiguous_destinations_or_data_loss() {
    for (action, input, name) in [
        (Action::GenerateTag, "<root>&am¦p;</root>", "child"),
        (Action::GenerateTag, "<root><!--x¦x--></root>", "child"),
        (Action::GenerateTag, "<root><![CDATA[x¦x]]></root>", "child"),
        (Action::GenerateTag, "<root>¦</root>", "bad name"),
        (Action::DeleteTag, "<ro¦ot/>", ""),
        (
            Action::DeleteAttribute,
            "<root xm¦lns:p='urn:test'><p:a/></root>",
            "",
        ),
        (Action::RenameTag, "<root><x¦/></root>", "p:x"),
        (Action::RenameTag, "<!DOCTYPE root><r¦oot/>", "wrap"),
        (Action::RenameAttribute, "<root a¦='x' b='y' />", "b"),
        (
            Action::RenameAttribute,
            "<root xmlns:p='urn:ns' xmlns:q='urn:ns' a¦='x' p:b='y' />",
            "q:b",
        ),
        (
            Action::UnwrapTag,
            "<root><x¦ xml:lang='fr'>bonjour</x></root>",
            "",
        ),
        (Action::UnwrapTag, "<r¦oot><a/><b/></root>", ""),
        (
            Action::ConvertTagContentsToAttribute,
            "<root><x¦><!--note--></x></root>",
            "value",
        ),
        (
            Action::ReplaceTagWithAttribute,
            "<root><x¦ id='v'>text</x></root>",
            "value",
        ),
        (
            Action::ReplaceTagWithAttribute,
            "<root value='v'><x¦>text</x></root>",
            "value",
        ),
        (
            Action::MoveAttributeIn,
            "<root a¦='x'><child/><child/></root>",
            "child",
        ),
        (
            Action::MoveAttributeIn,
            "<root xmlns:p='urn:one' p:fl¦ag='x'><child xmlns:p='urn:two'/></root>",
            "child",
        ),
        (
            Action::MoveAttributeOut,
            "<root xmlns:p='urn:one'><child xmlns:p='urn:two' p:fl¦ag='x'/></root>",
            "",
        ),
        (
            Action::MoveAttributeOut,
            "<root a='x'><child a¦='y'/></root>",
            "",
        ),
        (Action::RenameTag, "<root><x¦></root>", "valid"),
        (Action::AddAttribute, "<ro¦ot a='1'a='2'/>", "valid"),
        (Action::AddAttribute, "<ro¦ot a='?'/>", "xml:invalid:name"),
    ] {
        assert!(run(action, "xml", input, name, "").is_err(), "{input}");
    }
}

#[test]
fn html_columns_cover_header_and_body_without_touching_other_tables() {
    let html = concat!(
        "<!doctype html><script>const text = '<table><tr><td>fake</td></tr></table>';</script>",
        "<table><caption>First</caption><thead><TR><TH>A</TH><TH>B</TH></TR></thead>",
        "<tbody><tr><td title='>'>first</td><td>sec¦ond</td></tr></tbody></table>",
        "<table><tr><td>other</td></tr></table>",
    );
    let before = run(Action::ColumnBefore, "html", html, "", "").unwrap();
    assert!(before.contains("<TH>A</TH><TH></TH><TH>B</TH>"));
    assert!(before.contains("<td title='>'>first</td><td></td><td>second</td>"));
    let after = run(Action::ColumnAfter, "html", html, "", "").unwrap();
    assert!(after.contains("<TH>A</TH><TH>B</TH><TH></TH>"));
    assert!(after.contains("<td title='>'>first</td><td>second</td><td></td>"));
    assert!(before.ends_with("<table><tr><td>other</td></tr></table>"));
    assert!(
        after.contains("<script>const text = '<table><tr><td>fake</td></tr></table>';</script>")
    );
}

#[test]
fn html_columns_preserve_multiline_cell_indent_and_reject_unsafe_table_shapes() {
    let source = "<table>\r\n<tr>\r\n  <td>¦A</td>\r\n  <td>B</td>\r\n</tr>\r\n</table>";
    let plan = run(Action::ColumnAfter, "html", source, "", "").unwrap();
    assert!(plan.contains("  <td>A</td>\r\n  <td></td>\r\n  <td>B</td>"));
    for input in [
        "<table><tr><td rowspan=2>¦A</td></tr><tr><td>B</td></tr></table>",
        "<table><tr><td>¦A</td></tr><tr><td>A</td><td>B</td></tr></table>",
        "<table><tr><td>¦A<td>B</tr></table>",
        "<table><colgroup><col></colgroup><tr><td>¦A</td></tr></table>",
        "<table><caption>¦Caption</caption><tr><td>A</td></tr></table>",
        "<!--<table><tr><td>¦not a table</td></tr></table>-->",
    ] {
        assert!(
            run(Action::ColumnBefore, "html", input, "", "").is_err(),
            "{input}"
        );
    }
}
