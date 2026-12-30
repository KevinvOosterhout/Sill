use super::{Editor, MAX_FILE_BYTES, Syntax, check_source};
use std::io;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum FileEncoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

impl FileEncoding {
    pub(crate) const ALL: [Self; 4] = [Self::Utf8, Self::Utf8Bom, Self::Utf16Le, Self::Utf16Be];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
    }

    fn prefix(self) -> &'static [u8] {
        match self {
            Self::Utf8 => &[],
            Self::Utf8Bom => b"\xef\xbb\xbf",
            Self::Utf16Le => b"\xff\xfe",
            Self::Utf16Be => b"\xfe\xff",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum LineEnding {
    #[default]
    Lf,
    CrLf,
    Cr,
    Mixed,
}

impl LineEnding {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
            Self::Cr => "CR",
            Self::Mixed => "Mixed EOL",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Format {
    pub(super) encoding: FileEncoding,
    pub(super) line_ending: LineEnding,
}

impl Format {
    pub(crate) fn decode(bytes: &[u8]) -> io::Result<(String, Self)> {
        let encoding = [
            FileEncoding::Utf8Bom,
            FileEncoding::Utf16Le,
            FileEncoding::Utf16Be,
        ]
        .into_iter()
        .find(|encoding| bytes.starts_with(encoding.prefix()))
        .unwrap_or_default();
        let data = &bytes[encoding.prefix().len()..];
        let mut text = match encoding {
            FileEncoding::Utf8 | FileEncoding::Utf8Bom => std::str::from_utf8(data)
                .map(str::to_owned)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
            FileEncoding::Utf16Le | FileEncoding::Utf16Be => {
                let (pairs, remainder) = data.as_chunks::<2>();
                if !remainder.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Incomplete UTF-16 code unit",
                    ));
                }
                let units: Vec<_> = pairs
                    .iter()
                    .map(|&pair| {
                        if encoding == FileEncoding::Utf16Le {
                            u16::from_le_bytes(pair)
                        } else {
                            u16::from_be_bytes(pair)
                        }
                    })
                    .collect();
                String::from_utf16(&units)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
            }
        };
        check_source(text.as_bytes())?;
        let mut separators = [false; 3];
        let mut bytes = text.as_bytes().iter().copied().peekable();
        while let Some(byte) = bytes.next() {
            match byte {
                b'\r' if bytes.next_if_eq(&b'\n').is_some() => separators[1] = true,
                b'\r' => separators[2] = true,
                b'\n' => separators[0] = true,
                _ => {}
            }
        }
        let line_ending = match separators {
            [_, false, false] => LineEnding::Lf,
            [false, true, false] => {
                text = text.replace("\r\n", "\n");
                LineEnding::CrLf
            }
            [false, false, true] => {
                text = text.replace('\r', "\n");
                LineEnding::Cr
            }
            _ => LineEnding::Mixed,
        };
        Ok((
            text,
            Self {
                encoding,
                line_ending,
            },
        ))
    }

    // Callers have already checked the normalized source. Avoid allocating a second
    // file on the UI thread when the encoding cannot push it over the limit.
    pub(crate) fn check_size(self, text: &str) -> io::Result<()> {
        let factor = match self.encoding {
            FileEncoding::Utf16Le | FileEncoding::Utf16Be => 2,
            _ => 1,
        } * if self.line_ending == LineEnding::CrLf {
            2
        } else {
            1
        };
        if text.len() * factor + self.encoding.prefix().len() > MAX_FILE_BYTES {
            self.encode(text)?;
        }
        Ok(())
    }

    pub(crate) fn encode(self, text: &str) -> io::Result<Vec<u8>> {
        check_source(text.as_bytes())?;
        let source = match self.line_ending {
            LineEnding::Lf | LineEnding::Mixed => std::borrow::Cow::Borrowed(text),
            LineEnding::CrLf => {
                std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\n', "\r\n"))
            }
            LineEnding::Cr => {
                std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\n', "\r"))
            }
        };
        let mut bytes = self.encoding.prefix().to_vec();
        match self.encoding {
            FileEncoding::Utf8 | FileEncoding::Utf8Bom => {
                bytes.extend_from_slice(source.as_bytes())
            }
            FileEncoding::Utf16Le => bytes.extend(source.encode_utf16().flat_map(u16::to_le_bytes)),
            FileEncoding::Utf16Be => bytes.extend(source.encode_utf16().flat_map(u16::to_be_bytes)),
        }
        if bytes.len() > MAX_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The encoded file exceeds 2 MiB",
            ));
        }
        Ok(bytes)
    }
}

impl Editor {
    pub(crate) fn file_encoding(&self) -> Option<FileEncoding> {
        self.active_document().map(|doc| doc.format.encoding)
    }

    pub(crate) fn change_file_encoding(&mut self, encoding: FileEncoding) -> io::Result<()> {
        self.update_file_format(false, |format| format.encoding = encoding)
    }

    pub(crate) fn change_line_ending(&mut self, ending: LineEnding) -> io::Result<()> {
        self.update_file_format(ending != LineEnding::Mixed, |format| {
            format.line_ending = ending
        })
    }

    fn update_file_format(
        &mut self,
        normalize: bool,
        update: impl FnOnce(&mut Format),
    ) -> io::Result<()> {
        let index = self
            .active_index()
            .ok_or_else(|| io::Error::other("Open a file first."))?;
        let document = &mut self.documents[index];
        let mut format = document.format;
        update(&mut format);
        let prepared = if normalize && document.text.contains('\r') {
            std::borrow::Cow::Owned(document.text.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            std::borrow::Cow::Borrowed(document.text.as_str())
        };
        if format == document.format && prepared.as_ref() == document.text {
            return Ok(());
        }
        format.encode(&prepared)?;
        if let std::borrow::Cow::Owned(text) = prepared {
            document.replace_text(text);
        }
        document.format = format;
        document.update_dirty();
        self.revision = self.revision.wrapping_add(1);
        document.revision = self.revision;
        Ok(())
    }

    pub(crate) fn set_file_syntax(
        &mut self,
        choices: std::collections::BTreeMap<std::path::PathBuf, Syntax>,
    ) {
        for document in &mut self.documents {
            let syntax = choices
                .get(&document.path)
                .copied()
                .unwrap_or_else(|| Syntax::from_path(&document.path));
            if syntax != document.syntax {
                document.syntax = syntax;
                document.structure = None;
                document.test_markers = None;
                for view in &mut document.views {
                    view.layout = None;
                }
            }
        }
        self.file_syntax = choices;
    }

    pub(crate) fn primary_selection_range(&self) -> Option<std::ops::Range<usize>> {
        self.active_document()?.views[self.active_pane]
            .selection
            .clone()
            .filter(|selection| !selection.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn encoding_and_line_separator_edits_stay_unsaved_until_save() -> io::Result<()> {
        let project = tempfile::tempdir()?;
        let path = project.path().join("notes.txt");
        fs::write(&path, "emoji 😀\nnext\n")?;
        let mut editor = Editor::default();
        editor.open(&path)?;
        editor.change_file_encoding(FileEncoding::Utf16Be)?;
        editor.change_line_ending(LineEnding::Cr)?;
        assert!(editor.has_dirty());
        assert_eq!(fs::read_to_string(&path)?, "emoji 😀\nnext\n");
        editor.save_all()?;
        assert!(!editor.has_dirty());
        let bytes = fs::read(&path)?;
        assert!(bytes.starts_with(b"\xfe\xff"));
        let (text, format) = Format::decode(&bytes)?;
        assert_eq!(text, "emoji 😀\nnext\n");
        assert_eq!(format.line_ending, LineEnding::Cr);
        assert_eq!(format.encoding, FileEncoding::Utf16Be);
        Ok(())
    }

    #[test]
    fn mixed_line_endings_round_trip_until_converted() -> io::Result<()> {
        let input = b"\xef\xbb\xbfa\rb\nc\r\n";
        let (text, format) = Format::decode(input)?;
        assert_eq!(format.line_ending, LineEnding::Mixed);
        assert_eq!(format.encode(&text)?, input);
        Ok(())
    }
}
