use crate::theme::{self, dialog};
use eframe::egui;
use serde_json::{Value, json};
use std::{
    net::{SocketAddr, TcpStream},
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

struct Page {
    title: String,
    url: String,
    socket: url::Url,
}

enum Outcome {
    Pages(Vec<Page>),
    Reloaded,
}

#[derive(Default)]
pub(super) struct State {
    endpoint: Option<SocketAddr>,
    pages: Vec<Page>,
    selected: usize,
    pending: Option<Receiver<Result<Outcome, String>>>,
    error: Option<String>,
    message: Option<&'static str>,
}

impl State {
    pub(super) fn is_open(&self) -> bool {
        self.endpoint.is_some()
    }

    pub(super) fn open(&mut self, endpoint: SocketAddr, ctx: &egui::Context) {
        *self = Self {
            endpoint: Some(endpoint),
            ..Self::default()
        };
        self.start(ctx, move || discover(endpoint).map(Outcome::Pages));
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    ) {
        let (sender, receiver) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        self.error = None;
        self.message = None;
        match std::thread::Builder::new()
            .name("sill-browser-update".into())
            .spawn(move || {
                let _ = sender.send(job());
                repaint.request_repaint_of(viewport);
            }) {
            Ok(_) => self.pending = Some(receiver),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    pub(super) fn ui(&mut self, ctx: &egui::Context, current: Option<SocketAddr>, dirty: bool) {
        let Some(endpoint) = self.endpoint else {
            return;
        };
        let attached = current == Some(endpoint);
        if let Some(result) = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("The browser update worker stopped.".into()))
                }
                Err(TryRecvError::Empty) => None,
            })
        {
            self.pending = None;
            match result {
                Ok(Outcome::Pages(pages)) => {
                    self.pages = pages;
                    self.selected = 0;
                }
                Ok(Outcome::Reloaded) => self.message = Some("Chrome reloaded the selected page."),
                Err(error) => self.error = Some(error),
            }
        }
        let busy = self.pending.is_some();
        let response = dialog::show(ctx, egui::Id::new("workspace-live-edit"), 570.0, |ui| {
            let close = dialog::header(ui, "Update Application");
            ui.label("Reload an attached Chrome page to pick up saved HTML, CSS, and JavaScript changes.");
            if !attached {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "The browser debugger disconnected. Attach to Chrome again.",
                );
            }
            if dirty {
                ui.label("Save open files before updating the page.");
            }
            if busy {
                ui.spinner();
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if let Some(message) = self.message {
                ui.colored_label(crate::theme::colors(ui.ctx()).success, message);
            }
            if !self.pages.is_empty() {
                egui::ComboBox::from_id_salt("browser-update-target")
                    .selected_text(&self.pages[self.selected].title)
                    .show_ui(ui, |ui| {
                        for (index, page) in self.pages.iter().enumerate() {
                            ui.selectable_value(
                                &mut self.selected,
                                index,
                                format!("{} · {}", page.title, page.url),
                            );
                        }
                    });
            } else if !busy && self.error.is_none() {
                ui.label("Chrome returned no pages.");
            }
            let (reload, refresh) = dialog::footer(ui, |ui| {
                let reload = theme::primary_action(
                    ui,
                    attached && !dirty && !busy && !self.pages.is_empty(),
                    "Reload Page",
                )
                .clicked();
                let refresh = ui
                    .add_enabled(attached && !busy, egui::Button::new("Refresh Pages"))
                    .clicked();
                (reload, refresh)
            });
            (close, reload, refresh)
        });
        if response.inner.0 || response.should_close() {
            *self = Self::default();
        } else if response.inner.2 {
            self.start(ctx, move || discover(endpoint).map(Outcome::Pages));
        } else if response.inner.1
            && let Some(page) = self.pages.get(self.selected)
        {
            let websocket = page.socket.clone();
            self.start(ctx, move || {
                reload(endpoint, &websocket).map(|()| Outcome::Reloaded)
            });
        }
    }
}

fn discover(endpoint: SocketAddr) -> Result<Vec<Page>, String> {
    if !endpoint.ip().is_loopback() {
        return Err("Attach to a local Chrome debugger.".into());
    }
    let endpoint_url = format!("http://{endpoint}/json/list");
    let output = Command::new("curl")
        .args([
            "--disable",
            "--noproxy",
            "*",
            "--silent",
            "--show-error",
            "--fail",
            "--max-time",
            "5",
            "--max-filesize",
            "524288",
            "--url",
            &endpoint_url,
        ])
        .output()
        .map_err(|error| format!("Couldn’t read Chrome targets with curl. {error}"))?;
    if !output.status.success() || output.stdout.len() > 512 * 1024 {
        return Err("Couldn’t read page targets from the local Chrome debugger.".into());
    }
    let targets: Vec<Value> = serde_json::from_slice(&output.stdout)
        .map_err(|_| "Chrome returned an invalid list of page targets.")?;
    Ok(targets
        .iter()
        .filter_map(|target| page(endpoint, target))
        .take(80)
        .collect())
}

fn page(endpoint: SocketAddr, value: &Value) -> Option<Page> {
    if value["type"] != "page" {
        return None;
    }
    let url = url::Url::parse(value["url"].as_str()?).ok()?;
    if !matches!(url.scheme(), "http" | "https" | "file") {
        return None;
    }
    let socket = url::Url::parse(value["webSocketDebuggerUrl"].as_str()?).ok()?;
    if !valid_socket(&socket, endpoint) {
        return None;
    }
    Some(Page {
        title: value["title"]
            .as_str()
            .filter(|title| !title.is_empty())
            .unwrap_or("Browser page")
            .chars()
            .take(80)
            .collect(),
        url: url.as_str().chars().take(200).collect(),
        socket,
    })
}

fn valid_socket(socket: &url::Url, endpoint: SocketAddr) -> bool {
    endpoint.ip().is_loopback()
        && socket.scheme() == "ws"
        && socket.port_or_known_default() == Some(endpoint.port())
        && socket.path().starts_with("/devtools/page/")
        && matches!(socket.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
        && socket.username().is_empty()
        && socket.password().is_none()
}

fn reload(endpoint: SocketAddr, socket: &url::Url) -> Result<(), String> {
    if !valid_socket(socket, endpoint) {
        return Err("The selected target is no longer a local browser page.".into());
    }
    let stream = TcpStream::connect_timeout(&endpoint, Duration::from_secs(3))
        .map_err(|error| error.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| error.to_string())?;
    let (mut client, _) = tungstenite::client::client_with_config(
        socket.as_str(),
        stream,
        Some(tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(512 * 1024))),
    )
    .map_err(|error| format!("Couldn’t connect to the Chrome page. {error}"))?;
    client
        .send(tungstenite::Message::Text(
            json!({"id":1,"method":"Page.reload","params":{"ignoreCache":true}})
                .to_string()
                .into(),
        ))
        .map_err(|error| format!("Couldn’t request a page reload. {error}"))?;
    let start = Instant::now();
    for _ in 0..60 {
        if start.elapsed() > Duration::from_secs(6) {
            break;
        }
        let response = client
            .read()
            .map_err(|error| format!("Chrome did not acknowledge the reload. {error}"))?;
        if let Ok(text) = response.into_text()
            && let Ok(payload) = serde_json::from_str::<Value>(&text)
            && payload["id"] == 1
        {
            return if payload["error"].is_null() {
                Ok(())
            } else {
                Err("Chrome declined the page reload.".into())
            };
        }
    }
    Err("Chrome did not acknowledge the reload.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a loopback TCP socket"]
    fn sends_page_reload_over_a_local_websocket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let message = socket.read().unwrap().into_text().unwrap();
            let payload: Value = serde_json::from_str(&message).unwrap();
            assert_eq!(payload["method"], "Page.reload");
            assert_eq!(payload["params"]["ignoreCache"], true);
            socket
                .send(tungstenite::Message::Text(r#"{"id":1,"result":{}}"#.into()))
                .unwrap();
        });
        let page = url::Url::parse(&format!("ws://{endpoint}/devtools/page/test")).unwrap();
        reload(endpoint, &page).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn only_uses_real_pages_of_the_selected_local_browser_endpoint() {
        let endpoint = "127.0.0.1:9222".parse().unwrap();
        let target = |kind, socket| json!({"type":kind,"title":"Test","url":"http://localhost:3000","webSocketDebuggerUrl":socket});
        assert!(
            page(
                endpoint,
                &target("page", "ws://localhost:9222/devtools/page/1")
            )
            .is_some()
        );
        assert!(
            page(
                endpoint,
                &target("page", "ws://foreign.test:9222/devtools/page/1")
            )
            .is_none()
        );
        assert!(
            page(
                endpoint,
                &target("page", "ws://localhost:9223/devtools/page/1")
            )
            .is_none()
        );
        assert!(
            page(
                endpoint,
                &target("service_worker", "ws://localhost:9222/devtools/page/1")
            )
            .is_none()
        );
    }
}
