use std::io;

// Parse JSON into a compact document while moving object members as intact
// source slices. This keeps duplicate keys, numeric lexemes and string escapes.
pub(super) fn rearrange_json(text: &str) -> io::Result<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text)?;
    let mut parser = Json { text, offset: 0 };
    let organized = parser.value(0)?;
    crate::editing::format_json(&organized)
}

struct Json<'a> {
    text: &'a str,
    offset: usize,
}

impl Json<'_> {
    fn trim(&mut self) {
        self.offset = self.text.len() - self.text[self.offset..].trim_start().len();
    }

    fn next(&mut self) -> Option<u8> {
        self.trim();
        self.text.as_bytes().get(self.offset).copied()
    }

    fn string(&mut self) -> io::Result<&str> {
        let start = self.offset;
        self.offset += 1;
        loop {
            let ch = self
                .text
                .as_bytes()
                .get(self.offset)
                .copied()
                .ok_or_else(invalid_json)?;
            self.offset += 1;
            if ch == b'"' {
                return Ok(&self.text[start..self.offset]);
            }
            if ch == b'\\' {
                self.offset += 1;
            }
        }
    }

    fn value(&mut self, level: usize) -> io::Result<String> {
        if level >= 128 {
            return Err(invalid_json());
        }
        match self.next().ok_or_else(invalid_json)? {
            b'"' => Ok(self.string()?.into()),
            b'{' => {
                self.offset += 1;
                let mut pairs = Vec::new();
                while self.next() != Some(b'}') {
                    if self.next() != Some(b'"') {
                        return Err(invalid_json());
                    }
                    let identity = self.string()?.to_owned();
                    let key =
                        serde_json::from_str::<String>(&identity).map_err(|_| invalid_json())?;
                    if self.next() != Some(b':') {
                        return Err(invalid_json());
                    }
                    self.offset += 1;
                    let value = self.value(level + 1)?;
                    pairs.push((key, identity, value));
                    if self.next() != Some(b',') {
                        break;
                    }
                    self.offset += 1;
                }
                if self.next() != Some(b'}') {
                    return Err(invalid_json());
                }
                self.offset += 1;
                pairs.sort_by(|first, second| first.0.cmp(&second.0));
                Ok(format!(
                    "{{{}}}",
                    pairs
                        .into_iter()
                        .map(|(_, key, value)| format!("{key}:{value}"))
                        .collect::<Vec<_>>()
                        .join(",")
                ))
            }
            b'[' => {
                self.offset += 1;
                let mut out = "[".to_owned();
                while self.next() != Some(b']') {
                    out.push_str(&self.value(level + 1)?);
                    if self.next() != Some(b',') {
                        break;
                    }
                    self.offset += 1;
                    out.push(',');
                }
                if self.next() != Some(b']') {
                    return Err(invalid_json());
                }
                self.offset += 1;
                out.push(']');
                Ok(out)
            }
            _ => {
                let start = self.offset;
                self.offset += self.text[start..]
                    .find(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ']' | '}'))
                    .unwrap_or(self.text.len() - start);
                (self.offset > start)
                    .then(|| self.text[start..self.offset].to_owned())
                    .ok_or_else(invalid_json)
            }
        }
    }
}

fn invalid_json() -> io::Error {
    io::Error::other("The file contains invalid or too deeply nested JSON.")
}

pub(super) fn copyright_header(
    source: &str,
    prefix: &str,
    suffix: &str,
    year: &str,
    owner: &str,
) -> io::Result<String> {
    let owner = owner.trim();
    let year = year.trim();
    if owner.is_empty()
        || owner.chars().any(char::is_control)
        || owner.contains("-->")
        || year.len() != 4
        || !year.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(io::Error::other(
            "Enter a four-digit year and the copyright owner’s name.",
        ));
    }
    let notice = format!("{prefix}Copyright (c) {year} {owner}{suffix}");
    let line_end =
        |line: &str| line.len() + usize::from(source.as_bytes().get(line.len()) == Some(&b'\n'));
    let first = source.lines().next().unwrap_or_default();
    let mut start = if first.starts_with("#!") && !first.starts_with("#![") {
        line_end(first)
    } else {
        0
    };
    if prefix == "# "
        && let Some(line) = source[start..].lines().next()
        && line.trim_start().starts_with('#')
        && (line.contains("coding:") || line.contains("coding="))
    {
        start +=
            line.len() + usize::from(source.as_bytes().get(start + line.len()) == Some(&b'\n'));
    }
    let mut offset = start;
    for line in source[start..].split_inclusive('\n').take(12) {
        let header = line.trim();
        if header.starts_with(prefix) && header[prefix.len()..].starts_with("Copyright (c) ") {
            let newline = if line.ends_with('\n') { "\n" } else { "" };
            return Ok(format!(
                "{}{notice}{newline}{}",
                &source[..offset],
                &source[offset + line.len()..]
            ));
        }
        if !header.is_empty() && !header.starts_with(prefix.trim_end()) {
            break;
        }
        offset += line.len();
    }
    let line_break = if start > 0 && !source[..start].ends_with('\n') {
        "\n"
    } else {
        ""
    };
    Ok(format!(
        "{}{line_break}{notice}\n{}",
        &source[..start],
        &source[start..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rearranges_json_without_losing_duplicate_keys_or_number_spelling() {
        let output =
            rearrange_json(r#"{"z": 1.2300, "a": [1, {"b":true,"a":null}], "z": 1e5}"#).unwrap();
        assert_eq!(output.matches("\"z\"").count(), 2);
        assert!(output.contains("1.2300") && output.contains("1e5"));
        assert!(output.find("\"a\"").unwrap() < output.find("\"z\"").unwrap());
    }

    #[test]
    fn copyright_preserves_a_python_interpreter_and_encoding_header() {
        let source = "#!/usr/bin/env python\n# coding: utf-8\nprint(0)\n";
        let result = copyright_header(source, "# ", "", "2026", "Example").unwrap();
        assert_eq!(
            result,
            "#!/usr/bin/env python\n# coding: utf-8\n# Copyright (c) 2026 Example\nprint(0)\n"
        );
        assert!(
            copyright_header(&result, "# ", "", "2027", "Example")
                .unwrap()
                .contains("# Copyright (c) 2027 Example")
        );
    }
}
