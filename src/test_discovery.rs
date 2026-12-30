use crate::{editing::CodeStructure, editor::Syntax};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

pub struct TestMarker {
    pub line: usize,
    pub name: String,
    pub suite: Option<String>,
    pub kind: TestMarkerKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TestMarkerKind {
    Pytest,
    Unittest,
    Python,
    Rust,
    JavaScript,
}

pub fn python_markers(path: &Path, text: &str, pytest: bool, unittest: bool) -> Vec<TestMarker> {
    if path.extension().is_none_or(|ext| ext != "py") {
        return Vec::new();
    }
    let pytest = pytest
        && path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.starts_with("test_") || stem.ends_with("_test"));
    if !pytest && !unittest {
        return Vec::new();
    }
    let mut markers = Vec::new();
    let mut classes: Vec<TestClass<'_>> = Vec::new();
    let mut context = LineContext::default();
    for (line, source) in text.lines().enumerate() {
        let statement = source.trim_start_matches([' ', '\t', '\x0c']);
        if !context.starts_statement(source) || statement.is_empty() || statement.starts_with('#') {
            continue;
        }

        let indent = source[..source.len() - statement.len()]
            .bytes()
            .fold(0, |width, byte| match byte {
                b'\t' => width + 8 - width % 8,
                b'\x0c' => 0,
                _ => width + 1,
            });
        while classes.last().is_some_and(|class| indent <= class.indent) {
            classes.pop();
        }
        let direct = if let Some(class) = classes.last_mut() {
            indent == *class.body_indent.get_or_insert(indent)
        } else {
            indent == 0
        };
        if !direct {
            continue;
        }

        if let Some(name) = declaration_name(statement, "class") {
            let test_case = statement.split_once('(').is_some_and(|(_, bases)| {
                bases
                    .split([',', ')'])
                    .any(|base| base.trim().ends_with("TestCase"))
            });
            classes.push(TestClass {
                name,
                indent,
                body_indent: None,
                test_case,
            });
        } else if let Some(name) = declaration_name(statement, "def").or_else(|| {
            let rest = statement.strip_prefix("async")?;
            declaration_name(rest.strip_prefix([' ', '\t'])?.trim_start(), "def")
        }) && name.starts_with("test")
        {
            let pytest_case = pytest
                && classes
                    .iter()
                    .all(|class| class.name.starts_with("Test") || class.test_case);
            let unittest_case = unittest && classes.last().is_some_and(|class| class.test_case);
            let kind = match (pytest_case, unittest_case) {
                (true, true) => TestMarkerKind::Python,
                (true, false) => TestMarkerKind::Pytest,
                (false, true) => TestMarkerKind::Unittest,
                (false, false) => continue,
            };
            let qualified = classes
                .iter()
                .map(|class| class.name)
                .chain(std::iter::once(name))
                .collect::<Vec<_>>()
                .join("::");
            markers.push(TestMarker {
                line,
                name: qualified,
                suite: None,
                kind,
            });
        }
    }
    markers
}

struct TestClass<'a> {
    name: &'a str,
    indent: usize,
    body_indent: Option<usize>,
    test_case: bool,
}

fn declaration_name<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let tail = line
        .strip_prefix(keyword)?
        .strip_prefix([' ', '\t'])?
        .trim_start();
    let end = tail
        .find(|character: char| character != '_' && !character.is_alphanumeric())
        .unwrap_or(tail.len());
    let (name, signature) = tail.split_at(end);
    signature
        .trim_start()
        .starts_with(['(', ':', '['])
        .then_some(name)
}

#[derive(Default)]
struct LineContext {
    quote: Option<Quote>,
    brackets: usize,
    continued: bool,
}

#[derive(Clone, Copy)]
struct Quote {
    byte: u8,
    triple: bool,
}

static TEST_ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)^#\s*\[\s*(?:[A-Za-z_]\w*::\s*)*test(?:\s*\([^]]*\))?\s*\]").unwrap()
});
static RUST_MODULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^mod\s+(?:r#)?(\w+)\s*\{").unwrap());
static RUST_FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^fn\s+(?:r#)?(\w+)").unwrap());
static JS_DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)^(test|it|describe)(?:\.(?:only|skip|todo|concurrent|sequential|fails))?\s*\(\s*(?:"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|`((?:\\.|[^`\\])*)`)"#).unwrap()
});

pub fn rust_markers(text: &str, structure: &CodeStructure) -> Vec<TestMarker> {
    let syntax = Syntax::Rust;
    let mut scopes = Vec::<(&str, usize)>::new();
    let mut markers = Vec::new();
    let mut pending = false;
    for (offset, line, token) in code_tokens(syntax, text) {
        while scopes.last().is_some_and(|(_, end)| *end <= offset) {
            scopes.pop();
        }
        let rest = &text[offset..];
        match token {
            "#" if TEST_ATTRIBUTE.is_match(rest) => pending = true,
            "mod" => {
                pending = false;
                let Some(module) = RUST_MODULE.captures(rest) else {
                    continue;
                };
                let brace = offset + module.get(0).expect("entire match").end() - 1;
                if let Some((_, end)) = structure.matching_brackets(brace)
                    && end > brace
                {
                    scopes.push((module.get(1).expect("module name").as_str(), end));
                }
            }
            "fn" if pending => {
                pending = false;
                if let Some(function) = RUST_FUNCTION.captures(rest) {
                    let name = scopes
                        .iter()
                        .map(|(name, _)| *name)
                        .chain([function.get(1).expect("function name").as_str()])
                        .collect::<Vec<_>>()
                        .join("::");
                    markers.push(TestMarker {
                        line,
                        name,
                        suite: None,
                        kind: TestMarkerKind::Rust,
                    });
                }
            }
            "const" | "struct" | "enum" | "impl" | ";" => pending = false,
            _ => {}
        }
    }
    markers.dedup_by_key(|marker| marker.line);
    markers
}

pub fn javascript_markers(text: &str, structure: &CodeStructure) -> Vec<TestMarker> {
    let syntax = Syntax::TypeScript;
    let mut scopes = Vec::<(String, usize)>::new();
    let mut markers = Vec::new();
    for (offset, line, token) in code_tokens(syntax, text) {
        while scopes.last().is_some_and(|(_, end)| *end <= offset) {
            scopes.pop();
        }
        if !matches!(token, "test" | "it" | "describe") || text[..offset].trim_end().ends_with('.')
        {
            continue;
        }
        let Some(call) = JS_DECLARATION.captures(&text[offset..]) else {
            continue;
        };
        let Some(name) = [2, 3, 4].into_iter().find_map(|index| call.get(index)) else {
            continue;
        };
        if name.as_str().contains("${") || name.as_str().contains('\\') {
            continue;
        }
        if token == "describe" {
            let prefix = call.get(0).expect("entire match").as_str();
            let brace = offset + prefix.find('(').expect("call parenthesis");
            if let Some((_, end)) = structure.matching_brackets(brace)
                && end > brace
            {
                scopes.push((name.as_str().to_owned(), end));
            }
        } else {
            let suite = scopes
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(" > ");
            markers.push(TestMarker {
                line,
                name: name.as_str().to_owned(),
                suite: (!suite.is_empty()).then_some(suite),
                kind: TestMarkerKind::JavaScript,
            });
        }
    }
    markers.dedup_by_key(|marker| marker.line);
    markers
}

fn code_tokens(syntax: Syntax, text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut rest = text;
    let mut offset = 0;
    let mut line = 0;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (length, _) = syntax.token(rest);
        let (token, tail) = rest.split_at(length);
        let position = (offset, line, token);
        line += token.bytes().filter(|byte| *byte == b'\n').count();
        offset += length;
        rest = tail;
        Some(position)
    })
}

pub(crate) fn python_statement_offsets(text: &str) -> Vec<usize> {
    let mut context = LineContext::default();
    let mut offset = 0;
    let mut statements = Vec::new();
    for line in text.split_inclusive('\n') {
        if context.starts_statement(line) {
            statements.push(offset);
        }
        offset += line.len();
    }
    statements
}

impl LineContext {
    fn starts_statement(&mut self, line: &str) -> bool {
        let starts = self.quote.is_none() && self.brackets == 0 && !self.continued;
        self.continued = false;
        let mut bytes = line.as_bytes();
        while let Some((&byte, rest)) = bytes.split_first() {
            bytes = rest;
            if byte == b'\\' {
                if rest.is_empty() {
                    self.continued = true;
                    break;
                }
                bytes = &rest[1..];
                continue;
            }
            if let Some(quote) = self.quote {
                if byte == quote.byte && (!quote.triple || rest.starts_with(&[byte; 2])) {
                    self.quote = None;
                    if quote.triple {
                        bytes = &rest[2..];
                    }
                }
                continue;
            }
            match byte {
                b'#' => break,
                b'\'' | b'"' => {
                    let triple = rest.starts_with(&[byte; 2]);
                    self.quote = Some(Quote { byte, triple });
                    if triple {
                        bytes = &rest[2..];
                    }
                }
                b'(' | b'[' | b'{' => self.brackets += 1,
                b')' | b']' | b'}' => self.brackets = self.brackets.saturating_sub(1),
                _ => {}
            }
        }
        if !self.continued && self.quote.is_some_and(|quote| !quote.triple) {
            self.quote = None;
        }
        starts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_functions_and_methods_on_declaration_lines() {
        let source = r#"
@pytest.mark.parametrize(
    "value", [1, 2],
)
def test_values(value):
    def test_local(): ...

class TestOuter(Base):
    async def test_method(self): ...

    class TestInner:
        def test_nested_class(self): ...

    class Helper:
        def test_uncollected(self): ...

class Helper:
    def test_uncollected(self): ...

async def test_after_class(): ...
"#;
        let markers = python_markers(Path::new("tests/test_values.py"), source, true, false);
        assert_eq!(
            markers
                .iter()
                .map(|marker| (marker.line, marker.name.as_str()))
                .collect::<Vec<_>>(),
            [
                (4, "test_values"),
                (8, "TestOuter::test_method"),
                (11, "TestOuter::TestInner::test_nested_class"),
                (19, "test_after_class"),
            ]
        );
    }

    #[test]
    fn ignores_declarations_in_strings_comments_and_non_test_files() {
        let source = r#"
value = r"""
def test_in_string(): ...
"""
# def test_in_comment(): ...
value = ("continued \
def test_in_escaped_string(): ..."
)
def test_real(): ...
"#;
        let markers = python_markers(Path::new("sample_test.py"), source, true, false);
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].name, "test_real");
        assert!(python_markers(Path::new("sample.py"), source, true, false).is_empty());
        assert!(python_markers(Path::new("sample_test.pyi"), source, true, false).is_empty());
    }

    #[test]
    fn distinguishes_pytest_functions_from_unittest_methods_in_one_file() {
        let source = concat!(
            "def test_function(): ...\n",
            "class TestFixture(unittest.TestCase):\n",
            "    def test_method(self): ...\n",
        );
        let markers = python_markers(Path::new("test_sample.py"), source, true, true);
        assert_eq!(markers.len(), 2);
        assert!(matches!(markers[0].kind, TestMarkerKind::Pytest));
        assert!(matches!(markers[1].kind, TestMarkerKind::Python));
        let markers = python_markers(Path::new("sample.py"), source, true, true);
        assert_eq!(markers.len(), 1);
        assert!(matches!(markers[0].kind, TestMarkerKind::Unittest));
    }
}
