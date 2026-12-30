use super::{
    FileCoverage, MAX_REPORT_BYTES, TestCase, TestLocation, TestReport, TestStatus, lcov,
    project_file,
};
use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const MAX_CASES: usize = 50_000;
const MAX_DETAIL: usize = 8_192;

pub(crate) fn import_coverage(path: &Path, root: &Path) -> io::Result<Vec<FileCoverage>> {
    let report = lcov::read(path, root, root)?
        .ok_or_else(|| io::Error::other("The LCOV file is unavailable."))?;
    if report.is_empty() {
        return Err(io::Error::other("No project coverage records were found."));
    }
    Ok(report)
}

pub(crate) fn write_coverage(path: &Path, root: &Path, records: &[FileCoverage]) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Choose a destination file."))?;
    let mut output = tempfile::NamedTempFile::new_in(directory)?;
    for file in records {
        let path = file
            .path
            .strip_prefix(root)
            .unwrap_or(&file.path)
            .to_string_lossy();
        if path.contains(['\n', '\r']) {
            continue;
        }
        writeln!(output, "SF:{path}")?;
        for &line in &file.covered {
            writeln!(output, "DA:{line},1")?;
        }
        for &line in &file.missed {
            writeln!(output, "DA:{line},0")?;
        }
        writeln!(output, "end_of_record")?;
    }
    output
        .persist_noclobber(path)
        .map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn import_junit(path: &Path, root: &Path) -> io::Result<TestReport> {
    let bytes = xml_source(path)?;
    let mut reader = Reader::from_str(&bytes);
    let mut report = TestReport::default();
    let mut case = None::<TestCase>;
    let mut in_detail = false;
    loop {
        match reader.read_event().map_err(io::Error::other)? {
            Event::Start(node) | Event::Empty(node)
                if node.local_name().as_ref() == b"testcase" =>
            {
                if let Some(case) = case.take() {
                    report.cases.push(case);
                }
                if report.cases.len() == MAX_CASES {
                    return Err(io::Error::other("JUnit report exceeds 50,000 test cases."));
                }
                let name =
                    attribute(&node, b"name", &reader).unwrap_or_else(|| "Unnamed test".into());
                let suite = attribute(&node, b"classname", &reader);
                let duration = attribute(&node, b"time", &reader)
                    .and_then(|value| value.parse::<f64>().ok())
                    .filter(|value| value.is_finite() && *value >= 0.0);
                let source = attribute(&node, b"file", &reader)
                    .and_then(|file| project_file(root, root, Path::new(&file)))
                    .map(|path| TestLocation {
                        path,
                        line: attribute(&node, b"line", &reader)
                            .and_then(|n| n.parse().ok())
                            .unwrap_or(1),
                    });
                case = Some(TestCase {
                    id: name,
                    suite,
                    selector: None,
                    duration,
                    source,
                    status: TestStatus::Passed,
                    failure: None,
                    detail: String::new(),
                });
            }
            Event::Start(node) | Event::Empty(node) => {
                if let Some(case) = &mut case {
                    match node.local_name().as_ref() {
                        b"failure" | b"error" => {
                            case.status = TestStatus::Failed;
                            in_detail = true;
                        }
                        b"skipped" => {
                            case.status = TestStatus::Skipped;
                            in_detail = true;
                        }
                        _ => (),
                    }
                    if in_detail && let Some(message) = attribute(&node, b"message", &reader) {
                        append(&mut case.detail, &message);
                    }
                }
            }
            Event::End(node) => match node.local_name().as_ref() {
                b"testcase" => {
                    if let Some(case) = case.take() {
                        report.cases.push(case);
                    }
                    in_detail = false;
                }
                b"failure" | b"error" | b"skipped" => in_detail = false,
                _ => (),
            },
            Event::Text(text) if in_detail => {
                if let Some(case) = &mut case
                    && let Ok(text) = text.xml_content(XmlVersion::Implicit1_0)
                {
                    append(&mut case.detail, &text);
                }
            }
            Event::CData(text) if in_detail => {
                if let Some(case) = &mut case
                    && let Ok(text) = text.decode()
                {
                    append(&mut case.detail, &text);
                }
            }
            Event::DocType(_) => {
                return Err(io::Error::other("JUnit reports must not contain a DTD."));
            }
            Event::Eof => break,
            _ => (),
        }
    }
    report.cases.extend(case);
    if report.cases.is_empty() {
        return Err(io::Error::other("No JUnit test cases were found."));
    }
    Ok(report)
}

pub(crate) fn import_valgrind(path: &Path, root: &Path) -> io::Result<Vec<TestCase>> {
    let input = xml_source(path)?;
    let mut reader = Reader::from_str(&input);
    let mut reports = Vec::new();
    let mut error = None::<TestCase>;
    let mut field = String::new();
    let mut detail = String::new();
    let mut directory = String::new();
    let mut file_name = String::new();
    let mut line = 0;
    loop {
        match reader.read_event().map_err(io::Error::other)? {
            Event::Start(node) => {
                let name = node.local_name();
                let name = std::str::from_utf8(name.as_ref()).unwrap_or("");
                if name == "error" {
                    error = Some(TestCase {
                        id: "Valgrind error".into(),
                        suite: Some("Valgrind".into()),
                        selector: None,
                        status: TestStatus::Failed,
                        duration: None,
                        source: None,
                        failure: None,
                        detail: String::new(),
                    });
                }
                if name == "frame" {
                    directory.clear();
                    file_name.clear();
                    line = 0;
                }
                field.clear();
                field.push_str(name);
            }
            Event::Text(text) => {
                if let Some(error) = &mut error
                    && let Ok(text) = text.xml_content(XmlVersion::Implicit1_0)
                {
                    match field.as_str() {
                        "kind" => error.id = text.trim().chars().take(200).collect(),
                        "what" | "auxwhat" | "text" => append(&mut error.detail, &text),
                        "fn" => {
                            append(&mut detail, &text);
                            append(&mut detail, "\n");
                        }
                        "dir" => directory = text.trim().chars().take(2048).collect(),
                        "file" => file_name = text.trim().chars().take(512).collect(),
                        "line" => line = text.trim().parse().unwrap_or(0),
                        _ => {}
                    }
                }
            }
            Event::End(node) => {
                field.clear();
                if node.local_name().as_ref() == b"frame"
                    && let Some(error) = &mut error
                    && error.source.is_none()
                    && line > 0
                    && !file_name.is_empty()
                {
                    let path = Path::new(&directory).join(&file_name);
                    error.source =
                        project_file(root, root, &path).map(|path| TestLocation { path, line });
                }
                if node.local_name().as_ref() == b"error"
                    && let Some(mut error) = error.take()
                {
                    append(&mut error.detail, "\n");
                    append(&mut error.detail, &detail);
                    detail.clear();
                    reports.push(error);
                    if reports.len() > MAX_CASES {
                        return Err(io::Error::other("Valgrind report exceeds 50,000 errors."));
                    }
                }
            }
            Event::DocType(_) => {
                return Err(io::Error::other("Valgrind reports must not contain a DTD."));
            }
            Event::Eof => break,
            _ => (),
        }
    }
    if reports.is_empty() {
        return Err(io::Error::other("No Valgrind error records were found."));
    }
    Ok(reports)
}

fn xml_source(path: &Path) -> io::Result<String> {
    let metadata = path.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_REPORT_BYTES {
        return Err(io::Error::other("Choose an XML report under 32 MiB."));
    }
    let mut input = String::new();
    File::open(path)?
        .take(MAX_REPORT_BYTES + 1)
        .read_to_string(&mut input)?;
    if input.len() as u64 > MAX_REPORT_BYTES {
        return Err(io::Error::other("The XML report exceeds 32 MiB."));
    }
    Ok(input)
}

fn attribute(node: &BytesStart<'_>, name: &[u8], reader: &Reader<&[u8]>) -> Option<String> {
    node.try_get_attribute(name)
        .ok()??
        .decoded_and_normalized_value(XmlVersion::Implicit1_0, reader.decoder())
        .ok()
        .map(|value| value.chars().take(MAX_DETAIL).collect())
}

fn append(output: &mut String, text: &str) {
    let mut limit = MAX_DETAIL.saturating_sub(output.len()).min(text.len());
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    output.push_str(&text[..limit]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imports_junit_cases_and_resolves_project_locations() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let root = folder.path().canonicalize()?;
        std::fs::write(root.join("test.rs"), "test contents")?;
        let file = root.join("results.xml");
        std::fs::write(
            &file,
            r#"<testsuites><testsuite><testcase name="pass" /><testcase name="fail" file="test.rs" line="3"><failure message="Wrong result">Expected five</failure></testcase><testcase name="skip"><skipped/></testcase></testsuite></testsuites>"#,
        )?;
        let report = import_junit(&file, &root)?;
        assert_eq!(report.cases.len(), 3);
        assert_eq!(report.cases[1].source.as_ref().unwrap().line, 3);
        assert_eq!(report.cases[1].status, TestStatus::Failed);
        assert!(report.cases[1].detail.contains("Expected five"));
        assert_eq!(report.cases[2].status, TestStatus::Skipped);
        Ok(())
    }
}
