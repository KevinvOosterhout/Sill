use crate::lsp::{read_framed_message, write_message};
use eframe::egui;
use serde_json::Value;
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone)]
pub(super) enum Endpoint {
    Process {
        program: std::path::PathBuf,
        args: Vec<String>,
        cwd: std::path::PathBuf,
    },
    Tcp(SocketAddr),
}

pub(super) struct Transport {
    incoming: Receiver<Result<Value, String>>,
    outgoing: SyncSender<Value>,
    _lifetime: mpsc::Sender<()>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl Transport {
    pub fn open(endpoint: Endpoint, ctx: &egui::Context) -> io::Result<Self> {
        let (send, incoming) = mpsc::sync_channel(16);
        let (outgoing, receive) = mpsc::sync_channel(128);
        let (lifetime, wait) = mpsc::channel();
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let log = stderr.clone();
        let events = Events {
            sender: send,
            ctx: ctx.clone(),
            viewport: ctx.viewport_id(),
        };
        thread::Builder::new()
            .name("debug adapter".into())
            .spawn(move || {
                let result = match endpoint {
                    Endpoint::Process { program, args, cwd } => {
                        let mut command = Command::new(&program);
                        #[cfg(target_os = "macos")]
                        crate::runner::add_macos_tool_paths(&mut command);
                        command.args(args).current_dir(cwd);
                        run_process(command, receive, wait, &events, log)
                            .map_err(|error| format!("{}: {error}", program.display()))
                    }
                    Endpoint::Tcp(address) => run_socket(address, receive, wait, &events)
                        .map_err(|error| format!("Debug adapter at {address}: {error}")),
                };
                if let Err(message) = result {
                    events.send(Err(message));
                }
            })?;
        Ok(Self {
            incoming,
            outgoing,
            _lifetime: lifetime,
            stderr,
        })
    }

    pub fn send(&self, message: Value) -> Result<(), String> {
        self.outgoing
            .try_send(message)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => "The debug adapter is busy.".into(),
                mpsc::TrySendError::Disconnected(_) => "The debug adapter disconnected.".into(),
            })
    }

    pub fn receive(&self) -> Option<Result<Value, String>> {
        match self.incoming.try_recv() {
            Ok(message) => Some(message),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("The debug adapter disconnected.".into())),
        }
    }

    pub fn diagnostic(&self) -> Option<String> {
        let bytes = self.stderr.lock().ok()?;
        let text = String::from_utf8_lossy(&bytes);
        let line = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())?;
        Some(line.chars().take(360).collect())
    }

    #[cfg(test)]
    pub fn mock() -> (Self, Receiver<Value>, SyncSender<Result<Value, String>>) {
        let (adapter, incoming) = mpsc::sync_channel(16);
        let (outgoing, requests) = mpsc::sync_channel(128);
        let (lifetime, _) = mpsc::channel();
        (
            Self {
                incoming,
                outgoing,
                _lifetime: lifetime,
                stderr: Arc::new(Mutex::new(Vec::new())),
            },
            requests,
            adapter,
        )
    }
}

#[derive(Clone)]
struct Events {
    sender: SyncSender<Result<Value, String>>,
    ctx: egui::Context,
    viewport: egui::ViewportId,
}

impl Events {
    fn send(&self, message: Result<Value, String>) -> bool {
        if self.sender.send(message).is_err() {
            return false;
        }
        self.ctx.request_repaint_of(self.viewport);
        true
    }
}

fn run_process(
    mut command: Command,
    receive: Receiver<Value>,
    wait: Receiver<()>,
    events: &Events,
    log: Arc<Mutex<Vec<u8>>>,
) -> io::Result<()> {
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
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let workers = thread::Builder::new()
        .name("debug adapter stderr".into())
        .spawn(move || {
            let mut bytes = [0; 1024];
            while let Ok(size @ 1..) = stderr.read(&mut bytes) {
                let Ok(mut log) = log.lock() else { break };
                let excess = (log.len() + size).saturating_sub(4096);
                log.drain(..excess);
                log.extend_from_slice(&bytes[..size]);
            }
        })
        .and_then(|_| workers(input, output, receive, events));
    if workers.is_ok() {
        let _ = wait.recv();
    }
    terminate(&mut child);
    workers
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // Only the adapter's own process group is affected. Attached targets keep their group.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn run_socket(
    address: SocketAddr,
    receive: Receiver<Value>,
    wait: Receiver<()>,
    events: &Events,
) -> io::Result<()> {
    let stream = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    stream.set_nodelay(true)?;
    let result = workers(stream.try_clone()?, stream.try_clone()?, receive, events);
    if result.is_ok() {
        let _ = wait.recv();
    }
    let _ = stream.shutdown(Shutdown::Both);
    result
}

fn workers(
    mut input: impl Write + Send + 'static,
    output: impl Read + Send + 'static,
    receive: Receiver<Value>,
    events: &Events,
) -> io::Result<()> {
    let writer = events.clone();
    thread::Builder::new()
        .name("debug adapter writer".into())
        .spawn(move || {
            for message in receive {
                if let Err(error) = write_message(&mut input, &message) {
                    writer.send(Err(error.to_string()));
                    break;
                }
            }
        })?;
    let mut output = BufReader::new(output);
    let events = events.clone();
    thread::Builder::new()
        .name("debug adapter reader".into())
        .spawn(move || {
            loop {
                let message = read_framed_message(&mut output, 4 * 1024 * 1024)
                    .map_err(|error| error.to_string());
                let failed = message.is_err();
                if !events.send(message) || failed {
                    break;
                }
            }
        })?;
    Ok(())
}
