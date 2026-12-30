use std::ops::Range;

use super::{Inputs, Plan, Source};

mod lexer;
use lexer::{Token, inline_trivia_end, lex};

#[derive(Clone, Copy)]
pub(in crate::workspace) enum Action {
    ModifyObject,
    ExtractRoutine,
    Alias,
    ExtractCte,
}

pub(super) fn available(_action: Action, request: &Source) -> bool {
    request
        .path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sql") || ext.eq_ignore_ascii_case("ddl"))
}

pub(super) fn plan(action: Action, source: &Source, inputs: &Inputs) -> Result<Plan, String> {
    if !available(action, source) {
        return Err("Open a SQL or DDL file to refactor it.".into());
    }
    let text = source.text.as_str();
    if text.len() > 16 * 1024 * 1024 {
        return Err("SQL refactoring supports files up to 16 MiB.".into());
    }
    let tokens = lex(text)?;
    let selection = source.selection.clone();
    let statement = statement_at(&tokens, text, &selection)?;
    let edits = match action {
        Action::ModifyObject => modify_object(text, statement, inputs)?,
        Action::ExtractRoutine => extract_routine(text, statement, &selection, inputs)?,
        Action::Alias => table_alias(text, statement.tokens, &selection, &inputs.name)?,
        Action::ExtractCte => extract_cte(text, statement.tokens, &selection, &inputs.name)?,
    };

    let mut result = text.to_owned();
    for (range, replacement) in edits.into_iter().rev() {
        result.replace_range(range, &replacement);
    }
    Ok(Plan {
        text: result,
        creates: Vec::new(),
    })
}

type Edit = (Range<usize>, String);

struct Statement<'a, 't> {
    tokens: &'t [Token<'a>],
    semicolon: Option<Token<'a>>,
}

fn statement_at<'a, 't>(
    tokens: &'t [Token<'a>],
    text: &str,
    selection: &Range<usize>,
) -> Result<Statement<'a, 't>, String> {
    let selected = text
        .get(selection.clone())
        .ok_or("The SQL selection is invalid.")?;
    let start = selection.start + selected.len() - selected.trim_start().len();
    let end = start + selected.trim().len();
    let mut first = 0;
    for (index, terminator) in tokens.iter().copied().enumerate() {
        if terminator.depth == 0 && terminator.symbol(";") {
            if let Some(statement) = tokens.get(first..index).filter(|parts| !parts.is_empty())
                && parts_start(statement) <= start
                && (end <= terminator.start || (!selection.is_empty() && end == terminator.end))
            {
                return Ok(Statement {
                    tokens: statement,
                    semicolon: Some(terminator),
                });
            }
            first = index + 1;
        }
    }
    if let Some(statement) = tokens.get(first..).filter(|parts| !parts.is_empty())
        && parts_start(statement) <= start
        && end <= text.len()
    {
        return Ok(Statement {
            tokens: statement,
            semicolon: None,
        });
    }
    Err("Place the caret or selection in a single SQL statement.".into())
}

fn parts_start(tokens: &[Token<'_>]) -> usize {
    tokens.first().map_or(0, |token| token.start)
}

fn is_word(token: Option<&Token<'_>>, word: &str) -> bool {
    token.is_some_and(|token| token.word(word))
}

fn one_of(token: Token<'_>, words: &[&str]) -> bool {
    words.iter().any(|word| token.word(word))
}

fn path_end(tokens: &[Token<'_>], start: usize) -> Option<usize> {
    let first = *tokens.get(start)?;
    first.identifier()?;
    let mut end = start + 1;
    while let Some(dot) = tokens
        .get(end)
        .filter(|dot| dot.symbol(".") && dot.depth == first.depth)
    {
        if !tokens
            .get(end + 1)
            .is_some_and(|part| part.depth == dot.depth && part.identifier().is_some())
        {
            break;
        }
        end += 2;
    }
    Some(end)
}

fn closing(tokens: &[Token<'_>], open: usize) -> Option<usize> {
    let depth = tokens.get(open)?.depth;
    tokens
        .iter()
        .enumerate()
        .skip(open + 1)
        .find_map(|(index, token)| (token.depth == depth && token.symbol(")")).then_some(index))
}

fn user_identifier(name: &str) -> Result<String, String> {
    let name = name.trim();
    let mut bytes = name.bytes();
    if name.len() > 63
        || !bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err("Enter a SQL name up to 63 characters using letters, digits and underscores. Start with a letter or underscore.".into());
    }
    Ok(name.to_owned())
}

fn quoted(identifier: &str) -> String {
    format!("\"{identifier}\"")
}

fn collision(token: Token<'_>, name: &str) -> bool {
    token
        .identifier()
        .is_some_and(|id| id.eq_ignore_ascii_case(name))
}

fn whitespace_between(text: &str, tokens: &[Token<'_>]) -> bool {
    tokens
        .windows(2)
        .all(|pair| text[pair[0].end..pair[1].start].trim().is_empty())
}

fn newline(text: &str) -> &str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn type_name(text: &str, tokens: &[Token<'_>]) -> Result<String, String> {
    let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
        return Err("Each column needs a SQL type.".into());
    };
    let invalid = "Enter a SQL type, for example bigint, numeric(10,2), or public.status.";
    let mut index = path_end(tokens, 0).ok_or(invalid)?;
    if index == 1
        && one_of(*first, &["character", "char", "bit", "national", "double"])
        && tokens.get(index).is_some_and(|token| {
            (first.word("double") && token.word("precision"))
                || (one_of(*first, &["character", "char", "bit"]) && token.word("varying"))
                || (first.word("national") && one_of(*token, &["character", "char"]))
        })
    {
        index += 1;
        if first.word("national") && is_word(tokens.get(index), "varying") {
            index += 1;
        }
    }
    if tokens.get(index).is_some_and(|token| token.symbol("(")) {
        let end = closing(tokens, index).ok_or(invalid)?;
        let arguments = &tokens[index + 1..end];
        if arguments.is_empty()
            || arguments.len().is_multiple_of(2)
            || arguments.iter().enumerate().any(|(i, token)| {
                if i % 2 == 0 {
                    !token.number()
                } else {
                    !token.symbol(",")
                }
            })
        {
            return Err(invalid.into());
        }
        index = end + 1;
    }
    if one_of(*first, &["time", "timestamp"])
        && tokens
            .get(index)
            .is_some_and(|token| one_of(*token, &["with", "without"]))
        && is_word(tokens.get(index + 1), "time")
        && is_word(tokens.get(index + 2), "zone")
    {
        index += 3;
    }
    while tokens.get(index).is_some_and(|token| token.symbol("[]")) {
        index += 1;
    }
    if index != tokens.len() || !whitespace_between(text, tokens) {
        return Err(invalid.into());
    }
    Ok(text[first.start..last.end].to_owned())
}

fn modify_object(
    text: &str,
    statement: Statement<'_, '_>,
    inputs: &Inputs,
) -> Result<Vec<Edit>, String> {
    let tokens = statement.tokens;
    let unsupported =
        "Place the caret in a CREATE TABLE statement with explicit column definitions.";
    if !is_word(tokens.first(), "create") {
        return Err(unsupported.into());
    }
    let mut start = 1;
    if tokens
        .get(start)
        .is_some_and(|token| one_of(*token, &["temp", "temporary", "unlogged"]))
    {
        start += 1;
    }
    if !is_word(tokens.get(start), "table") {
        return Err(unsupported.into());
    }
    start += 1;
    if is_word(tokens.get(start), "if")
        && is_word(tokens.get(start + 1), "not")
        && is_word(tokens.get(start + 2), "exists")
    {
        start += 3;
    }
    let end = path_end(tokens, start).ok_or(unsupported)?;
    let open = tokens
        .get(end)
        .filter(|token| token.symbol("("))
        .ok_or(unsupported)?;
    let close = closing(tokens, end).ok_or(unsupported)?;
    if tokens[close + 1..]
        .iter()
        .any(|token| one_of(*token, &["as", "partition", "inherits", "go", "engine"]))
    {
        return Err(
            "Choose a standalone table declaration with explicit column definitions.".into(),
        );
    }
    let definitions = &tokens[end + 1..close];
    if definitions
        .iter()
        .any(|token| token.depth == open.depth + 1 && token.word("like"))
    {
        return Err("Expand inherited column definitions before generating ALTER TABLE.".into());
    }
    let columns = definitions
        .split(|token| token.depth == open.depth + 1 && token.symbol(","))
        .filter_map(|column| column.first())
        .filter(|token| {
            !one_of(
                **token,
                &[
                    "constraint",
                    "primary",
                    "unique",
                    "check",
                    "foreign",
                    "exclude",
                ],
            )
        })
        .copied()
        .collect::<Vec<_>>();
    let details = inputs.details.trim();
    let arguments = lex(details)?;
    if !whitespace_between(details, &arguments)
        || arguments.first().is_none_or(|token| token.start != 0)
        || arguments
            .last()
            .is_none_or(|token| token.end != details.len())
    {
        return Err("Enter the operation details without comments.".into());
    }
    let operation = match inputs.name.trim().to_ascii_lowercase().as_str() {
        "add column" => {
            let name = user_identifier(arguments[0].text)?;
            if columns.iter().any(|token| collision(*token, &name)) {
                return Err("The table already has a column with that name.".into());
            }
            format!(
                "ADD COLUMN {} {}",
                quoted(&name),
                type_name(details, &arguments[1..])?
            )
        }
        "rename column" => {
            let [old, to, new] = arguments.as_slice() else {
                return Err(
                    "Enter the current and new column names as old_name TO new_name.".into(),
                );
            };
            let old_name = old.identifier().ok_or("Enter an existing column name.")?;
            let existing = columns
                .iter()
                .find(|token| token.identifier().is_some_and(|id| id == old_name))
                .ok_or("The current column was not found in the table definition.")?;
            if !to.word("to") {
                return Err("Separate the current and new column names with TO.".into());
            }
            let name = user_identifier(new.text)?;
            if columns.iter().any(|token| collision(*token, &name)) {
                return Err("The table already has a column with that name.".into());
            }
            format!("RENAME COLUMN {} TO {}", existing.text, quoted(&name))
        }
        "rename table" => {
            let name = user_identifier(details)?;
            if collision(tokens[end - 1], &name) {
                return Err("Enter a different table name.".into());
            }
            format!("RENAME TO {}", quoted(&name))
        }
        _ => return Err("Choose add column, rename column, or rename table.".into()),
    };
    let target = &text[tokens[start].start..tokens[end - 1].end];
    if !whitespace_between(text, &tokens[start..end]) {
        return Err(
            "Move comments out of the qualified table name before generating ALTER TABLE.".into(),
        );
    }
    let line = newline(text);
    let insert_at = statement
        .semicolon
        .map_or_else(|| tokens.last().unwrap().end, |token| token.end);
    let terminator = if statement.semicolon.is_some() {
        ""
    } else {
        ";"
    };
    // Keep trailing comments attached to the original declaration.
    let at = inline_trivia_end(text, insert_at);
    let trailing = &text[at..];
    let suffix =
        if trailing.starts_with('\n') || trailing.starts_with("\r\n") || trailing.is_empty() {
            ""
        } else {
            line
        };
    let mut edits = Vec::new();
    if at != insert_at && !terminator.is_empty() {
        edits.push((insert_at..insert_at, terminator.into()));
    }
    let same_position_terminator = if at == insert_at { terminator } else { "" };
    edits.push((
        at..at,
        format!("{same_position_terminator}{line}{line}ALTER TABLE {target} {operation};{suffix}"),
    ));
    Ok(edits)
}

fn with_body(tokens: &[Token<'_>]) -> Result<usize, String> {
    let unsupported = "Choose a SELECT with ordinary, non-recursive CTEs.";
    if !is_word(tokens.first(), "with") {
        return Ok(0);
    }
    let mut current = 1;
    loop {
        if is_word(tokens.get(current), "recursive")
            || tokens
                .get(current)
                .and_then(|token| token.identifier())
                .is_none()
        {
            return Err(unsupported.into());
        }
        current += 1;
        if tokens.get(current).is_some_and(|token| token.symbol("(")) {
            current = closing(tokens, current).ok_or(unsupported)? + 1;
        }
        if !is_word(tokens.get(current), "as") {
            return Err(unsupported.into());
        }
        current += 1;
        if is_word(tokens.get(current), "not") {
            current += 1;
        }
        if is_word(tokens.get(current), "materialized") {
            current += 1;
        }
        if !tokens.get(current).is_some_and(|token| token.symbol("("))
            || !is_word(tokens.get(current + 1), "select")
        {
            return Err(unsupported.into());
        }
        current = closing(tokens, current).ok_or(unsupported)? + 1;
        if !tokens.get(current).is_some_and(|token| token.symbol(",")) {
            return Ok(current);
        }
        current += 1;
    }
}

fn from_index(tokens: &[Token<'_>], select: usize) -> Option<usize> {
    tokens
        .iter()
        .enumerate()
        .skip(select + 1)
        .find_map(|(index, token)| {
            (token.depth == 0 && token.word("from") && !tokens[index - 1].word("distinct"))
                .then_some(index)
        })
}

fn clause_ends_relation(token: Token<'_>) -> bool {
    one_of(
        token,
        &[
            "where",
            "group",
            "having",
            "window",
            "order",
            "limit",
            "offset",
            "fetch",
            "for",
            "union",
            "intersect",
            "except",
            "qualify",
            "into",
            "returning",
        ],
    )
}

fn relation_starts<'a>(tokens: &'a [Token<'_>], from: usize) -> impl Iterator<Item = usize> + 'a {
    std::iter::once(from + 1).chain(
        tokens
            .iter()
            .enumerate()
            .skip(from + 1)
            .filter(|(_, token)| token.depth == 0)
            .take_while(|(_, token)| !clause_ends_relation(**token))
            .filter(|(_, token)| token.word("join") || token.symbol(","))
            .map(|(index, _)| index + 1),
    )
}

fn unsupported_select(token: Token<'_>) -> bool {
    token.depth == 0
        && one_of(
            token,
            &["into", "union", "intersect", "except", "for", "apply"],
        )
}

struct Relation {
    path: Range<usize>,
    alias: Option<usize>,
}

fn read_relation(tokens: &[Token<'_>], start: usize) -> Result<Relation, String> {
    let unsupported = "Table alias requires ordinary table names in FROM or JOIN.";
    let first = *tokens.get(start).ok_or(unsupported)?;
    let end = path_end(tokens, start).ok_or(unsupported)?;
    if end - start > 5
        || one_of(first, &["lateral", "only", "values"])
        || tokens.get(end).is_some_and(|token| {
            token.symbol("(")
                || one_of(
                    *token,
                    &[
                        "tablesample",
                        "indexed",
                        "not",
                        "partition",
                        "with",
                        "pivot",
                        "unpivot",
                        "sample",
                    ],
                )
        })
    {
        return Err(unsupported.into());
    }
    let alias = if is_word(tokens.get(end), "as") {
        tokens
            .get(end + 1)
            .and_then(|token| token.identifier())
            .ok_or(unsupported)?;
        Some(end + 1)
    } else {
        tokens.get(end).and_then(|token| {
            (!clause_ends_relation(*token)
                && !one_of(
                    *token,
                    &[
                        "join",
                        "on",
                        "using",
                        "natural",
                        "cross",
                        "inner",
                        "left",
                        "right",
                        "full",
                        "straight_join",
                    ],
                ))
            .then(|| token.identifier())
            .flatten()
            .map(|_| end)
        })
    };
    Ok(Relation {
        path: start..end,
        alias,
    })
}

impl Relation {
    fn visible_name<'a>(&self, tokens: &[Token<'a>]) -> std::borrow::Cow<'a, str> {
        tokens[self.alias.unwrap_or(self.path.end - 1)]
            .identifier()
            .unwrap()
    }
}

fn relation_contains(tokens: &[Token<'_>], relation: &Relation, selection: &Range<usize>) -> bool {
    let end = relation.alias.unwrap_or(relation.path.end - 1);
    tokens[relation.path.start].start <= selection.start && selection.end <= tokens[end].end
}

fn table_alias(
    text: &str,
    tokens: &[Token<'_>],
    selection: &Range<usize>,
    name: &str,
) -> Result<Vec<Edit>, String> {
    if !is_word(tokens.first(), "select")
        || tokens
            .iter()
            .skip(1)
            .any(|token| token.word("select") || unsupported_select(*token))
    {
        return Err(
            "Table alias currently supports a single top-level SELECT without subqueries.".into(),
        );
    }
    let from = from_index(tokens, 0).ok_or("The SELECT does not have a FROM clause.")?;
    let relations = relation_starts(tokens, from)
        .map(|start| read_relation(tokens, start))
        .collect::<Result<Vec<_>, _>>()?;
    let relation = relations
        .iter()
        .find(|relation| relation_contains(tokens, relation, selection))
        .ok_or("Place the caret or selection on a table name in FROM or JOIN.")?;
    let old_name = relation.visible_name(tokens);
    if relations
        .iter()
        .filter(|other| other.visible_name(tokens).eq_ignore_ascii_case(&old_name))
        .count()
        != 1
    {
        return Err("The selected table name is ambiguous in this query.".into());
    }
    let name = user_identifier(name)?;
    if tokens.iter().any(|token| collision(*token, &name)) {
        return Err("Choose an alias that the statement does not already use.".into());
    }
    let alias = quoted(&name);
    let mut edits = Vec::new();
    if let Some(old_alias) = relation.alias {
        edits.push((tokens[old_alias].range(), alias.clone()));
    } else {
        let insertion = tokens[relation.path.end - 1].end;
        edits.push((insertion..insertion, format!(" AS {alias}")));
    }

    let mut index = 0;
    while index < tokens.len() {
        if let Some(declaration) = relations
            .iter()
            .find(|relation| relation.path.start == index)
        {
            index = declaration
                .alias
                .map_or(declaration.path.end, |alias| alias + 1);
            continue;
        }
        let Some(end) = path_end(tokens, index) else {
            index += 1;
            continue;
        };
        let star = tokens.get(end).is_some_and(|token| token.symbol("."))
            && tokens.get(end + 1).is_some_and(|token| token.symbol("*"));
        let tail = if star { end } else { end - 2.min(end - index) };
        let function = tokens.get(end).is_some_and(|token| token.symbol("("));
        let type_or_collation = index > 0
            && (tokens[index - 1].symbol("::")
                || tokens[index - 1].word("collate")
                || tokens[index - 1].word("as"));
        if !function && !type_or_collation {
            if tail > index
                && tokens[tail - 1]
                    .identifier()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&old_name))
            {
                if tokens[tail - 1].identifier().as_deref() != Some(&old_name) {
                    return Err(
                        "A reference differs in identifier case from the table declaration.".into(),
                    );
                }
                let qualifier = &tokens[index..tail];
                if qualifier.len() > 1 {
                    let path = &tokens[relation.path.clone()];
                    if relation.alias.is_some()
                        || path.len() != qualifier.len()
                        || !path
                            .iter()
                            .step_by(2)
                            .zip(qualifier.iter().step_by(2))
                            .all(|(declared, used)| declared.identifier() == used.identifier())
                    {
                        return Err("A reference uses an unexpected schema qualifier for the selected table.".into());
                    }
                }
                if !whitespace_between(text, qualifier) {
                    return Err(
                        "Move comments out of table qualifiers before changing their alias.".into(),
                    );
                }
                edits.push((
                    qualifier.first().unwrap().start..qualifier.last().unwrap().end,
                    alias.clone(),
                ));
            } else if end == index + 1 && tokens[index].identifier().as_deref() == Some(&old_name) {
                return Err("A bare identifier may refer to the whole table row. Qualify its columns before changing the alias.".into());
            }
        }
        index = if star { end + 2 } else { end };
    }
    edits.sort_unstable_by_key(|(range, _)| range.start);
    Ok(edits)
}

fn extract_cte(
    text: &str,
    tokens: &[Token<'_>],
    selection: &Range<usize>,
    name: &str,
) -> Result<Vec<Edit>, String> {
    let select = with_body(tokens)?;
    if !is_word(tokens.get(select), "select")
        || tokens[select..]
            .iter()
            .any(|token| unsupported_select(*token) || token.word("lateral"))
    {
        return Err("Choose a FROM or JOIN subquery in a SELECT without LATERAL, APPLY, locking, or set operations.".into());
    }
    let from = from_index(tokens, select).ok_or("The SELECT does not have a FROM clause.")?;
    let selected = &text[selection.clone()];
    let start = selection.start + selected.len() - selected.trim_start().len();
    let end = start + selected.trim().len();
    let mut target = None;
    for open in relation_starts(tokens, from) {
        if !tokens.get(open).is_some_and(|token| token.symbol("("))
            || !is_word(tokens.get(open + 1), "select")
        {
            continue;
        }
        let close = closing(tokens, open).ok_or("Close the subquery before extracting it.")?;
        let outer = tokens[open].start..tokens[close].end;
        let inner = tokens[open].end..tokens[close].start;
        let body = &text[inner.clone()];
        let body_start = inner.start + body.len() - body.trim_start().len();
        let body_end = body_start + body.trim().len();
        let matches = if selection.is_empty() {
            outer.start <= start && end <= outer.end
        } else {
            (start == outer.start && end == outer.end) || (start == body_start && end == body_end)
        };
        if matches {
            target = Some((open, close, outer, inner));
            break;
        }
    }
    let (open, close, outer, inner) =
        target.ok_or("Select a complete FROM or JOIN subquery or place the caret inside it.")?;
    if tokens[open + 1..close].iter().any(|token| {
        token.parameter() || one_of(*token, &["into", "lateral", "apply", "for", "option"])
    }) {
        return Err("The subquery uses parameters, locking, or lateral references and cannot be moved safely.".into());
    }
    let name = user_identifier(name)?;
    if tokens.iter().any(|token| collision(*token, &name)) {
        return Err("Choose a CTE name that the statement does not already use.".into());
    }
    let name = quoted(&name);
    let line = newline(text);
    let prefix = if select == 0 { "WITH " } else { ", " };
    let insertion = tokens[select].start;
    let definition = format!("{prefix}{name} AS ({}){line}", &text[inner]);
    Ok(vec![(insertion..insertion, definition), (outer, name)])
}

fn extract_routine(
    text: &str,
    statement: Statement<'_, '_>,
    selection: &Range<usize>,
    inputs: &Inputs,
) -> Result<Vec<Edit>, String> {
    let tokens = statement.tokens;
    let Some((head, tail)) = tokens.first().zip(tokens.last()) else {
        return Err("Choose a complete SELECT to extract into a PostgreSQL function.".into());
    };
    if !head.word("select")
        || tokens.iter().any(|token| {
            token.parameter()
                || token.symbol(";")
                || one_of(*token, &["into", "for", "current_query"])
                || (token.depth == 0 && token.word("order"))
        })
    {
        return Err(
            "Choose a standalone SELECT without bind parameters, locking, or ORDER BY.".into(),
        );
    }
    let statement_end = statement.semicolon.map_or(tail.end, |token| token.end);
    if !selection.is_empty() {
        let selected = &text[selection.clone()];
        let start = selection.start + selected.len() - selected.trim_start().len();
        let end = start + selected.trim().len();
        if start != head.start || (end != tail.end && end != statement_end) {
            return Err(
                "Select the complete SELECT statement or place the caret inside it.".into(),
            );
        }
    }
    let parts = inputs
        .name
        .split('.')
        .map(user_identifier)
        .collect::<Result<Vec<_>, _>>()?;
    if parts.len() > 2 {
        return Err("Specify a function name or schema.function.".into());
    }
    let name = parts
        .iter()
        .map(|part| quoted(part))
        .collect::<Vec<_>>()
        .join(".");
    let details = inputs.details.trim();
    let returns = lex(details)?;
    if returns.first().is_none_or(|token| token.start != 0)
        || returns
            .last()
            .is_none_or(|token| token.end != details.len())
        || !whitespace_between(details, &returns)
    {
        return Err(
            "Enter the comma-separated PostgreSQL return names and types without comments.".into(),
        );
    }
    let mut names: Vec<String> = Vec::new();
    let mut columns = Vec::new();
    for column in returns.split(|token| token.depth == 0 && token.symbol(",")) {
        let first = column
            .first()
            .ok_or("Add a name and a type for every return column.")?;
        let column_name = user_identifier(first.text)?;
        if names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&column_name))
        {
            return Err("Each return column needs a unique name.".into());
        }
        columns.push(format!(
            "{} {}",
            quoted(&column_name),
            type_name(details, &column[1..])?
        ));
        names.push(column_name);
    }
    let end_of_projection = from_index(tokens, 0).unwrap_or_else(|| {
        tokens
            .iter()
            .position(|token| token.depth == 0 && clause_ends_relation(*token))
            .unwrap_or(tokens.len())
    });
    let projection = &tokens[1..end_of_projection];
    let actual = projection
        .iter()
        .filter(|token| token.depth == 0 && token.symbol(","))
        .count()
        + 1;
    if projection.is_empty()
        || (actual != columns.len()
            && !projection
                .iter()
                .any(|token| token.depth == 0 && token.symbol("*")))
    {
        return Err("Provide a return column name and type for every SELECT result column.".into());
    }
    let body_end = statement.semicolon.map_or(tail.end, |token| token.start);
    let body = &text[head.start..body_end];
    let mut marker = "$sill$".to_owned();
    for suffix in 1.. {
        if !body.contains(&marker) {
            break;
        }
        marker = format!("$sill_{suffix}$");
    }
    let line = newline(text);
    let definition = format!(
        "CREATE FUNCTION {name}(){line}RETURNS TABLE ({}){line}LANGUAGE SQL{line}AS {marker}{line}{body}{line}{marker};{line}{line}SELECT * FROM {name}();",
        columns.join(", "),
    );
    Ok(vec![(head.start..statement_end, definition)])
}

#[cfg(test)]
mod tests;
