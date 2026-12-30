use crate::theme;
use eframe::egui;
use serde_json::Value;
use std::{
    io::{self, Read, Seek, Write},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const LIMIT: u64 = 6 * 1024 * 1024;

#[derive(Default)]
pub(super) struct View {
    link: String,
    token: String,
    filter: String,
    error: Option<String>,
    pending: Option<Receiver<Result<Design, String>>>,
    design: Option<Design>,
    selected: usize,
}

struct Design {
    name: String,
    layers: Vec<Layer>,
    selected: usize,
}

struct Layer {
    id: String,
    name: String,
    kind: String,
    depth: usize,
    details: Vec<(String, String)>,
    search: String,
}

struct Link {
    file: String,
    node: Option<String>,
}

impl View {
    pub(super) fn seed(&mut self, link: &str) {
        if self.link.is_empty() && parse_link(link).is_ok() {
            self.link = link.into();
        }
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, inspect: bool) {
        if let Some(result) = self
            .pending
            .as_ref()
            .and_then(|pending| match pending.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err("The Figma request stopped.".into())),
                Err(TryRecvError::Empty) => None,
            })
        {
            self.pending = None;
            match result {
                Ok(design) => {
                    self.selected = design.selected;
                    self.design = Some(design);
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
        let busy = self.pending.is_some();
        let load = ui
            .add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        theme::text_field(&mut self.link)
                            .hint_text("Figma design link")
                            .char_limit(4096)
                            .desired_width(240.0),
                    );
                    ui.add(
                        theme::text_field(&mut self.token)
                            .hint_text("Access token")
                            .password(true)
                            .char_limit(512)
                            .desired_width(145.0),
                    );
                    theme::primary_action(
                        ui,
                        !self.link.trim().is_empty() && !self.token.trim().is_empty(),
                        "Load Layers",
                    )
                    .clicked()
                })
                .inner
            })
            .inner;
        if load {
            self.load(ui.ctx());
        }
        if busy {
            ui.spinner();
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some(design) = &self.design else {
            if !busy {
                ui.label("Use a Figma token with file content read access.");
            }
            return;
        };
        ui.label(&design.name);
        if inspect {
            egui::ComboBox::from_id_salt("figma-inspect-layer")
                .selected_text(
                    design
                        .layers
                        .get(self.selected)
                        .map_or("Select a layer", |layer| layer.name.as_str()),
                )
                .show_ui(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(225.0)
                        .show(ui, |ui| {
                            for (index, layer) in design.layers.iter().enumerate() {
                                ui.selectable_value(
                                    &mut self.selected,
                                    index,
                                    format!("{} · {}", layer.name, layer.kind),
                                );
                            }
                        });
                });
            if let Some(layer) = design.layers.get(self.selected) {
                if ui.button("Copy Properties").clicked() {
                    let text = layer
                        .details
                        .iter()
                        .map(|(key, value)| format!("{key}: {value}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.ctx().copy_text(text);
                }
                egui::ScrollArea::both().show(ui, |ui| {
                    egui::Grid::new("figma-properties")
                        .striped(true)
                        .show(ui, |ui| {
                            for (key, value) in &layer.details {
                                ui.label(key);
                                ui.monospace(value);
                                ui.end_row();
                            }
                        });
                });
            }
        } else {
            ui.add(
                theme::text_field(&mut self.filter)
                    .hint_text("Filter layers")
                    .char_limit(128),
            );
            let needle = self.filter.to_lowercase();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (index, layer) in design
                    .layers
                    .iter()
                    .enumerate()
                    .filter(|(_, layer)| layer.search.contains(&needle))
                {
                    ui.horizontal(|ui| {
                        ui.add_space(layer.depth as f32 * 12.0);
                        ui.selectable_value(&mut self.selected, index, &layer.name)
                            .on_hover_text(&layer.id);
                        ui.weak(&layer.kind);
                    });
                }
            });
        }
    }

    fn load(&mut self, ctx: &egui::Context) {
        let link = match parse_link(&self.link) {
            Ok(link) => link,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let token = self.token.trim().to_owned();
        if !token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            self.error = Some("Enter a valid Figma access token.".into());
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let repaint = ctx.clone();
        let viewport = ctx.viewport_id();
        self.error = None;
        match std::thread::Builder::new()
            .name("sill-figma-layers".into())
            .spawn(move || {
                let result = fetch(&link, &token).and_then(|json| parse_design(&json, &link));
                let _ = sender.send(result);
                repaint.request_repaint_of(viewport);
            }) {
            Ok(_) => self.pending = Some(receiver),
            Err(error) => self.error = Some(error.to_string()),
        }
    }
}

fn parse_link(input: &str) -> Result<Link, String> {
    let source = url::Url::parse(input.trim()).map_err(|_| "Enter a Figma design link.")?;
    if source.scheme() != "https"
        || !matches!(source.host_str(), Some("figma.com" | "www.figma.com"))
        || !source.username().is_empty()
        || source.password().is_some()
        || source.port().is_some()
    {
        return Err("Enter an HTTPS figma.com design link.".into());
    }
    let mut parts = source.path_segments().ok_or("Enter a Figma design link.")?;
    if !matches!(parts.next(), Some("design" | "file" | "proto" | "board")) {
        return Err("Use a link to a Figma design, file, prototype, or board.".into());
    }
    let file = parts
        .next()
        .filter(|key| {
            !key.is_empty()
                && key.len() <= 100
                && key.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .ok_or("The Figma link has no valid file key.")?
        .to_owned();
    let node = source
        .query_pairs()
        .find(|(key, _)| key == "node-id")
        .and_then(|(_, value)| {
            (value.len() <= 80
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b':' | b'-')))
            .then(|| value.replace('-', ":"))
        });
    Ok(Link { file, node })
}

fn fetch(link: &Link, token: &str) -> Result<Value, String> {
    let execute = || -> io::Result<Value> {
        let mut input = tempfile::tempfile()?;
        writeln!(input, "header = \"X-Figma-Token: {token}\"")?;
        input.rewind()?;
        let mut output = tempfile::tempfile()?;
        let mut url = url::Url::parse(&format!("https://api.figma.com/v1/files/{}", link.file))
            .map_err(io::Error::other)?;
        if let Some(node) = &link.node {
            url.query_pairs_mut().append_pair("ids", node);
        } else {
            url.query_pairs_mut().append_pair("depth", "4");
        }
        let mut command = Command::new("curl");
        #[cfg(target_os = "macos")]
        crate::runner::add_macos_tool_paths(&mut command);
        let mut child = command
            .args([
                "--disable",
                "--config",
                "-",
                "--silent",
                "--fail-with-body",
                "--max-time",
                "22",
                "--connect-timeout",
                "6",
                "--max-filesize",
                "6291456",
                "--proto",
                "=https",
                "--url",
                url.as_str(),
            ])
            .stdin(Stdio::from(input))
            .stdout(Stdio::from(output.try_clone()?))
            .stderr(Stdio::null())
            .spawn()?;
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if start.elapsed() < Duration::from_secs(24) => {
                    std::thread::sleep(Duration::from_millis(30))
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(result
                        .err()
                        .unwrap_or_else(|| io::Error::other("The request timed out.")));
                }
            }
        };
        output.rewind()?;
        let mut bytes = Vec::new();
        output.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::Error::other("The response exceeds 6 MiB."));
        }
        let json: Value = serde_json::from_slice(&bytes).map_err(|_| {
            io::Error::other(
                "Figma did not return a file response. Check the connection and permissions.",
            )
        })?;
        if !status.success() {
            let message = json["status"].as_i64().unwrap_or_default();
            return Err(io::Error::other(format!(
                "Figma declined the request ({message}). Check the file and token access."
            )));
        }
        Ok(json)
    };
    execute().map_err(|error| format!("Couldn’t load the Figma file. {error}"))
}

fn parse_design(value: &Value, link: &Link) -> Result<Design, String> {
    let mut layers = Vec::new();
    let name = value["name"]
        .as_str()
        .unwrap_or("Figma design")
        .chars()
        .take(180)
        .collect();
    layer(&value["document"], 0, &mut layers);
    if layers.is_empty() {
        return Err("Figma returned no layers for this file.".into());
    }
    let selected = link
        .node
        .as_ref()
        .and_then(|id| layers.iter().position(|layer| &layer.id == id))
        .unwrap_or_default();
    Ok(Design {
        name,
        layers,
        selected,
    })
}

fn layer(node: &Value, depth: usize, layers: &mut Vec<Layer>) {
    if depth > 12 || layers.len() >= 700 {
        return;
    }
    let (Some(id), Some(name), Some(kind)) = (
        node["id"].as_str(),
        node["name"].as_str(),
        node["type"].as_str(),
    ) else {
        return;
    };
    let name: String = name.chars().take(180).collect();
    let kind: String = kind.chars().take(70).collect();
    let mut details = vec![
        ("Name".into(), name.clone()),
        ("Layer ID".into(), id.into()),
        ("Type".into(), kind.clone()),
    ];
    let bounding = &node["absoluteBoundingBox"];
    for (field, label) in [
        ("x", "X"),
        ("y", "Y"),
        ("width", "Width"),
        ("height", "Height"),
    ] {
        if let Some(number) = bounding[field].as_f64() {
            details.push((label.into(), format!("{number:.2}")));
        }
    }
    for (field, label) in [
        ("layoutMode", "Layout"),
        ("itemSpacing", "Item Spacing"),
        ("paddingLeft", "Padding Left"),
        ("paddingRight", "Padding Right"),
        ("paddingTop", "Padding Top"),
        ("paddingBottom", "Padding Bottom"),
        ("opacity", "Opacity"),
        ("cornerRadius", "Corner Radius"),
        ("characters", "Text"),
    ] {
        if let Some(text) = scalar(&node[field]) {
            details.push((label.into(), text));
        }
    }
    for (field, label) in [
        ("fontFamily", "Font Family"),
        ("fontSize", "Font Size"),
        ("fontWeight", "Font Weight"),
        ("lineHeightPx", "Line Height"),
    ] {
        if let Some(text) = scalar(&node["style"][field]) {
            details.push((label.into(), text));
        }
    }
    for (field, label) in [("fills", "Fill"), ("strokes", "Stroke")] {
        if let Some(paint) = node[field].as_array().and_then(|values| {
            values
                .iter()
                .find(|paint| paint["type"] == "SOLID" && paint["visible"] != false)
        }) {
            let color = &paint["color"];
            let rgb = ["r", "g", "b"].map(|channel| {
                (color[channel].as_f64().unwrap_or_default().clamp(0.0, 1.0) * 255.0).round() as u8
            });
            details.push((
                label.into(),
                format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
            ));
        }
    }
    let search = format!("{name} {kind} {id}").to_lowercase();
    layers.push(Layer {
        id: id.into(),
        name,
        kind,
        depth,
        details,
        search,
    });
    for child in node["children"].as_array().into_iter().flatten().take(700) {
        layer(child, depth + 1, layers);
    }
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.chars().take(400).collect()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_named_layer_properties_and_selects_the_linked_node() {
        let link = parse_link("https://www.figma.com/design/AbC/name?node-id=1-2").unwrap();
        assert_eq!(link.node.as_deref(), Some("1:2"));
        assert!(parse_link("https://figma.com@example.test/design/file").is_err());
        let tree = serde_json::json!({"name":"Example","document":{"id":"0:0","name":"Root","type":"DOCUMENT",
            "children":[{"id":"1:2","name":"Text","type":"TEXT","absoluteBoundingBox":{"width":128},
                "style":{"fontFamily":"Inter"},"fills":[{"type":"SOLID","color":{"r":1,"g":0.5,"b":0}}]}]}});
        let design = parse_design(&tree, &link).unwrap();
        assert_eq!(design.selected, 1);
        assert!(
            design.layers[1]
                .details
                .contains(&("Fill".into(), "#FF8000".into()))
        );
        assert!(
            design.layers[1]
                .details
                .contains(&("Width".into(), "128.00".into()))
        );
    }
}
