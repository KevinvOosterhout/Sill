use crate::runner::{observe_exit, terminate};
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(in crate::workspace) fn command(root: &Path, program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(target_os = "macos")]
    crate::runner::add_macos_tool_paths(&mut command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

pub(in crate::workspace) fn capture(
    command: &mut Command,
    input: &[u8],
    limit: u64,
    canceled: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let output = (|| -> io::Result<_> {
        let mut stdin = tempfile::tempfile()?;
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        stdin.write_all(input)?;
        stdin.rewind()?;
        command
            .stdin(stdin)
            .stdout(Stdio::from(stdout.try_clone()?))
            .stderr(Stdio::from(stderr.try_clone()?));
        let mut child = command.spawn()?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            let conditions = (|| -> io::Result<_> {
                if canceled.load(Ordering::Acquire) {
                    return Err(io::Error::other("The operation was canceled."));
                }
                if Instant::now() >= deadline {
                    return Err(io::Error::other("The command timed out."));
                }
                if stdout.metadata()?.len() > limit || stderr.metadata()?.len() > 64 * 1024 {
                    return Err(io::Error::other("The command exceeded its output limit."));
                }
                observe_exit(&mut child)
            })();
            match conditions {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    let _ = terminate(&mut child);
                    let _ = child.wait();
                    return Err(error);
                }
            }
        };
        if !status.success() {
            stderr.rewind()?;
            stdout.rewind()?;
            let mut diagnostics = Vec::new();
            stderr.take(4096).read_to_end(&mut diagnostics)?;
            if diagnostics.is_empty() {
                stdout.take(4096).read_to_end(&mut diagnostics)?;
            }
            let message = String::from_utf8_lossy(&diagnostics);
            let message = message.trim();
            return Err(io::Error::other(if message.is_empty() {
                format!("Command failed ({status}).")
            } else {
                message.to_owned()
            }));
        }
        stdout.rewind()?;
        let mut result = Vec::new();
        stdout.take(limit + 1).read_to_end(&mut result)?;
        if result.len() as u64 > limit {
            return Err(io::Error::other("The command exceeded its output limit."));
        }
        Ok(result)
    })();
    output.map_err(|error| error.to_string())
}
