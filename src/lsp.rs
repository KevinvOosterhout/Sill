pub mod client;
mod install;
mod install_downloads;
pub(crate) mod refactoring;

pub mod languages;

use eframe::egui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

const MAX_MESSAGE: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

impl Position {
    pub fn at(text: &str, byte: usize) -> Self {
        let prefix = &text[..byte];
        let last_line = prefix.rsplit('\n').next().unwrap_or_default();
        Self {
            line: prefix.bytes().filter(|&ch| ch == b'\n').count() as u32,
            character: last_line.trim_end_matches('\r').encode_utf16().count() as u32,
        }
    }

    pub fn offset(self, text: &str) -> Option<usize> {
        let mut start = 0;
        let mut lines = text.split('\n');
        for _ in 0..self.line {
            start += lines.next()?.len() + 1;
        }
        let line = lines.next()?;
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut units = 0;
        for (byte, ch) in line.char_indices() {
            if units == self.character {
                return Some(start + byte);
            }
            units += ch.len_utf16() as u32;
        }
        // LSP positions beyond the end of a line are clamped to its end.
        (units <= self.character).then_some(start + line.len())
    }

    pub fn clamped(self, text: &str) -> Self {
        let (line, content) = text
            .split('\n')
            .enumerate()
            .take((self.line as usize).saturating_add(1))
            .last()
            .expect("splitting text yields at least one line");
        Self {
            line: line as u32,
            character: Self::clamp_column(self.character, content),
        }
    }

    pub fn clamp_column(character: u32, line: &str) -> u32 {
        let mut units = 0;
        for ch in line.trim_end_matches('\r').chars() {
            let next = units + ch.len_utf16() as u32;
            if next > character {
                break;
            }
            units = next;
        }
        units
    }
}

impl Span {
    pub fn bytes(self, text: &str) -> Option<Range<usize>> {
        let start = self.start.offset(text)?;
        let end = self.end.offset(text)?;
        (start <= end).then_some(start..end)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextEdit {
    pub range: Span,
    pub new_text: String,
}

pub fn edited_text(text: &str, edits: &[TextEdit]) -> Option<String> {
    let mut ranges: Vec<_> = edits
        .iter()
        .map(|edit| Some((edit.range.bytes(text)?, edit.new_text.as_str())))
        .collect::<Option<_>>()?;
    ranges.sort_by_key(|(range, _)| (range.start, range.end));
    let mut output = String::new();
    let mut end = 0;
    for (range, value) in ranges {
        if range.start < end {
            return None;
        }
        output.push_str(&text[end..range.start]);
        output.push_str(value);
        end = range.end;
    }
    output.push_str(&text[end..]);
    Some(output)
}

pub fn file_uri(path: &Path) -> Option<String> {
    Url::from_file_path(path).ok().map(String::from)
}

pub fn file_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    url.to_file_path().ok().map(crate::project::from_tool_path)
}

pub struct Connection {
    child: Option<Child>,
    incoming: Option<Receiver<Result<Value, String>>>,
    outgoing: SyncSender<Value>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl Connection {
    pub fn spawn(mut command: Command, ctx: &egui::Context) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let stderr = child.stderr.take().expect("piped stderr");
        let log = Arc::new(Mutex::new(Vec::new()));
        let (send, incoming) = mpsc::sync_channel(128);
        let (outgoing, receive) = mpsc::sync_channel(128);
        let reader_ctx = ctx.clone();
        let writer_ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let writer_errors = send.clone();
        let stderr_log = log.clone();
        let workers = thread::Builder::new()
            .name("lsp stderr".into())
            .spawn(move || {
                let mut stderr = stderr;
                let mut bytes = [0; 2048];
                while let Ok(size @ 1..) = stderr.read(&mut bytes) {
                    if let Ok(mut log) = stderr_log.lock() {
                        let excess = (log.len() + size).saturating_sub(2048);
                        log.drain(..excess);
                        log.extend_from_slice(&bytes[..size]);
                    }
                }
            })
            .and_then(|_| {
                thread::Builder::new()
                    .name("lsp writer".into())
                    .spawn(move || {
                        while let Ok(message) = receive.recv() {
                            if let Err(error) = write_message(&mut stdin, &message) {
                                let _ = writer_errors.send(Err(error.to_string()));
                                writer_ctx.request_repaint_of(viewport);
                                break;
                            }
                        }
                    })
            })
            .and_then(|_| {
                thread::Builder::new()
                    .name("lsp reader".into())
                    .spawn(move || {
                        loop {
                            let message =
                                read_message(&mut stdout).map_err(|error| error.to_string());
                            let failed = message.is_err();
                            if send.send(message).is_err() {
                                break;
                            }
                            reader_ctx.request_repaint_of(viewport);
                            if failed {
                                break;
                            }
                        }
                    })
            });
        if let Err(error) = workers {
            kill(&mut child);
            return Err(error);
        }
        Ok(Self {
            child: Some(child),
            incoming: Some(incoming),
            outgoing,
            stderr: log,
        })
    }

    pub fn send(&self, message: Value) -> Result<(), String> {
        self.outgoing
            .try_send(message)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => "Language server is busy".into(),
                mpsc::TrySendError::Disconnected(_) => "Language server disconnected".into(),
            })
    }

    pub fn receive(&self) -> Option<Result<Value, String>> {
        match self.incoming.as_ref()?.try_recv() {
            Ok(message) => Some(message),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Language server disconnected".into()))
            }
        }
    }

    pub fn error_detail(&self) -> Option<String> {
        let log = self.stderr.lock().ok()?;
        let message = String::from_utf8_lossy(&log);
        let line = message
            .lines()
            .map(str::trim)
            .rev()
            .find(|line| !line.is_empty())?;
        Some(line.chars().take(240).collect())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut child = self.child.take().expect("connected child");
        let incoming = self.incoming.take().expect("connected receiver");
        let outgoing = self.outgoing.clone();
        thread::spawn(move || {
            if outgoing
                .try_send(json!({"jsonrpc": "2.0", "id": "shutdown", "method": "shutdown"}))
                .is_ok()
            {
                let deadline = Instant::now() + Duration::from_millis(450);
                while let Some(time_left) = deadline.checked_duration_since(Instant::now()) {
                    let Ok(Ok(message)) = incoming.recv_timeout(time_left) else {
                        break;
                    };
                    if message["id"] == "shutdown" {
                        let _ = outgoing.try_send(json!({"jsonrpc": "2.0", "method": "exit"}));
                        while Instant::now() < deadline {
                            if matches!(child.try_wait(), Ok(Some(_))) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                        break;
                    }
                }
            }
            kill(&mut child);
        });
    }
}

fn kill(child: &mut Child) {
    terminate(child);
    let _ = child.wait();
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // The server was started in its own process group.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    let _ = child.kill();
}

pub(crate) fn write_message(mut output: impl Write, message: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    write!(output, "Content-Length: {}\r\n\r\n", bytes.len())?;
    output.write_all(&bytes)?;
    output.flush()
}

fn read_message(input: impl BufRead) -> io::Result<Value> {
    read_framed_message(input, MAX_MESSAGE)
}

pub(crate) fn read_framed_message(
    mut input: impl BufRead,
    max_message: usize,
) -> io::Result<Value> {
    let mut length = None;
    let mut header_bytes = 0;
    loop {
        let mut line = String::new();
        let read = std::io::Read::take(&mut input, 8193).read_line(&mut line)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Peer closed the protocol stream",
            ));
        }
        header_bytes += read;
        if header_bytes > 8192 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Protocol header too large",
            ));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length
        .filter(|&length| length <= max_message)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid protocol message length",
            )
        })?;
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_counts_bytes_and_reads_consecutive_messages() -> io::Result<()> {
        let first = json!({"jsonrpc": "2.0", "id": 1, "result": "É🦀"});
        let second = json!({"jsonrpc": "2.0", "method": "exit"});
        let mut buffer = Vec::new();
        write_message(&mut buffer, &first)?;
        write_message(&mut buffer, &second)?;
        let mut input = buffer.as_slice();
        assert_eq!(read_message(&mut input)?, first);
        assert_eq!(read_message(&mut input)?, second);
        assert_eq!(
            read_message(&mut input).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        Ok(())
    }

    #[test]
    fn positions_and_edits_use_utf16_offsets() {
        let text = "a🦀z\n東京\n";
        for (byte, _) in text.char_indices().chain([(text.len(), '\0')]) {
            assert_eq!(Position::at(text, byte).offset(text), Some(byte));
        }
        assert_eq!(
            Position {
                line: 0,
                character: 2
            }
            .offset(text),
            None
        );
        let edits = [
            TextEdit {
                range: Span {
                    start: Position {
                        line: 0,
                        character: 1,
                    },
                    end: Position {
                        line: 0,
                        character: 3,
                    },
                },
                new_text: "猫".into(),
            },
            TextEdit {
                range: Span::default(),
                new_text: "import\n".into(),
            },
        ];
        assert_eq!(
            edited_text(text, &edits).as_deref(),
            Some("import\na猫z\n東京\n")
        );
        assert!(edited_text(text, &[edits[0].clone(), edits[0].clone()]).is_none());
    }
}
