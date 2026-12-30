use std::path::PathBuf;

use super::*;

fn transformed(
    action: Action,
    text: &str,
    selection: Range<usize>,
    name: &str,
    details: &str,
) -> Result<String, String> {
    plan(
        action,
        &Source {
            root: PathBuf::from("/tmp/project"),
            path: PathBuf::from("/tmp/project/queries.sql"),
            text: text.into(),
            selection,
        },
        &Inputs {
            name: name.into(),
            details: details.into(),
        },
    )
    .map(|plan| plan.text)
}

#[test]
fn modifies_explicit_table_columns_and_keeps_inline_comments() {
    let source = "CREATE TABLE main.people(id INTEGER PRIMARY KEY, \"old name\" TEXT); -- keep\r\nSELECT 1;\r\n";
    assert_eq!(
        transformed(
            Action::ModifyObject,
            source,
            15..15,
            "add column",
            "score numeric(10,2)"
        )
        .unwrap(),
        "CREATE TABLE main.people(id INTEGER PRIMARY KEY, \"old name\" TEXT); -- keep\r\n\r\nALTER TABLE main.people ADD COLUMN \"score\" numeric(10,2);\r\nSELECT 1;\r\n",
    );
    let renamed = transformed(
        Action::ModifyObject,
        source,
        15..15,
        "rename column",
        "\"old name\" TO nickname",
    )
    .unwrap();
    assert!(
        renamed.contains("ALTER TABLE main.people RENAME COLUMN \"old name\" TO \"nickname\";")
    );
    let renamed_table = transformed(
        Action::ModifyObject,
        source,
        15..15,
        "rename table",
        "members",
    )
    .unwrap();
    assert!(renamed_table.contains("ALTER TABLE main.people RENAME TO \"members\";"));
    assert!(
        transformed(
            Action::ModifyObject,
            source,
            15..15,
            "add column",
            "id INTEGER"
        )
        .is_err()
    );
    assert!(
        transformed(
            Action::ModifyObject,
            source,
            15..15,
            "add column",
            "lives INTEGER; DROP TABLE people"
        )
        .is_err()
    );
}

#[test]
fn modify_object_preserves_comments_and_adds_a_missing_statement_terminator() {
    let source = "CREATE TABLE people(id integer) /* declaration comment */";
    assert_eq!(
        transformed(
            Action::ModifyObject,
            source,
            15..15,
            "add column",
            "nickname text"
        )
        .unwrap(),
        "CREATE TABLE people(id integer); /* declaration comment */\n\nALTER TABLE people ADD COLUMN \"nickname\" text;",
    );
}

#[test]
fn aliases_only_the_selected_relation_and_qualified_references() {
    let source = "SELECT main.people.id, people.*, links.person_id, 'people.id'\nFROM main.people -- people.id\nJOIN links ON people.id = links.person_id;";
    let table = source.rfind("main.people").unwrap();
    let result = transformed(Action::Alias, source, table..table, "p", "").unwrap();
    assert_eq!(
        result,
        "SELECT \"p\".id, \"p\".*, links.person_id, 'people.id'\nFROM main.people AS \"p\" -- people.id\nJOIN links ON \"p\".id = links.person_id;"
    );
    let source = "SELECT previous.id FROM people AS previous;";
    let table = source.find("people").unwrap();
    assert_eq!(
        transformed(Action::Alias, source, table..table, "p", "").unwrap(),
        "SELECT \"p\".id FROM people AS \"p\";",
    );
}

#[test]
fn alias_preserves_qualified_types_and_refuses_ambiguous_scopes() {
    let source = "SELECT CAST(people.id AS people.custom_type) FROM people;";
    let table = source.rfind("people").unwrap();
    assert_eq!(
        transformed(Action::Alias, source, table..table, "p", "").unwrap(),
        "SELECT CAST(\"p\".id AS people.custom_type) FROM people AS \"p\";",
    );

    for source in [
        "SELECT people.id FROM people, archive.people;",
        "SELECT (SELECT people.id) FROM people;",
        "SELECT to_jsonb(people) FROM people;",
        "SELECT main./* keep */people.id FROM main.people;",
    ] {
        let table = source.rfind("people").unwrap();
        assert!(
            transformed(Action::Alias, source, table..table, "p", "").is_err(),
            "{source}"
        );
    }
}

#[test]
fn extracts_ctes_without_losing_comments_aliases_or_existing_ctes() {
    let source = "SELECT v.id FROM (SELECT id /* keep */ FROM people) AS v WHERE v.id > 1;";
    let start = source.find('(').unwrap();
    let end = source.find(')').unwrap() + 1;
    assert_eq!(
        transformed(Action::ExtractCte, source, start..end, "visible", "").unwrap(),
        "WITH \"visible\" AS (SELECT id /* keep */ FROM people)\nSELECT v.id FROM \"visible\" AS v WHERE v.id > 1;",
    );
    let source = "WITH ids AS (SELECT 1 AS id)\nSELECT v.id FROM (SELECT id FROM ids) AS v;";
    let start = source.rfind("(SELECT").unwrap();
    let end = source.rfind(')').unwrap() + 1;
    assert_eq!(
        transformed(Action::ExtractCte, source, start..end, "visible", "").unwrap(),
        "WITH ids AS (SELECT 1 AS id)\n, \"visible\" AS (SELECT id FROM ids)\nSELECT v.id FROM \"visible\" AS v;",
    );

    for source in [
        "SELECT v.id FROM LATERAL (SELECT outer_table.id) v;",
        "SELECT v.id FROM (SELECT ? AS id) v;",
        "SELECT v.id FROM (SELECT id FROM visible) v;",
    ] {
        let start = source.find('(').unwrap();
        let end = source.find(')').unwrap() + 1;
        assert!(
            transformed(Action::ExtractCte, source, start..end, "visible", "").is_err(),
            "{source}"
        );
    }
}

#[test]
fn extracts_a_postgresql_function_and_leaves_other_statements_intact() {
    let source = "SELECT 'untouched';\nSELECT id, label FROM people /* keep */;\nSELECT 2;";
    let start = source.find("SELECT id").unwrap();
    let end = source.find("*/;").unwrap() + 3;
    assert_eq!(
        transformed(
            Action::ExtractRoutine,
            source,
            start..end,
            "public.people_report",
            "id bigint, label character varying(50)"
        )
        .unwrap(),
        "SELECT 'untouched';\nCREATE FUNCTION \"public\".\"people_report\"()\nRETURNS TABLE (\"id\" bigint, \"label\" character varying(50))\nLANGUAGE SQL\nAS $sill$\nSELECT id, label FROM people /* keep */\n$sill$;\n\nSELECT * FROM \"public\".\"people_report\"();\nSELECT 2;",
    );
    let source = "SELECT '$sill$'::text AS label;";
    let result = transformed(
        Action::ExtractRoutine,
        source,
        0..source.len(),
        "report",
        "label text",
    )
    .unwrap();
    assert!(result.contains("AS $sill_1$\nSELECT '$sill$'::text AS label\n$sill_1$;"));

    for source in [
        "SELECT $1;",
        "SELECT id, label FROM people;",
        "SELECT id FROM people ORDER BY id;",
    ] {
        assert!(
            transformed(
                Action::ExtractRoutine,
                source,
                0..source.len(),
                "report",
                "id bigint"
            )
            .is_err(),
            "{source}"
        );
    }
}
