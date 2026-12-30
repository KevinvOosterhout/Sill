use super::{NotebookInspector, job, python_command};
use crate::theme;
use crate::{editor::Editor, project::Project, runner::Runner};
use base64::Engine;
use eframe::egui;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

const KERNEL: &str = include_str!("notebook_kernel.py");
const MAX_CELLS: usize = 512;

pub(super) struct Notebook {
    path: PathBuf,
    revision: u64,
    json: Value,
    cells: Vec<String>,
    selected: usize,
    dirty: bool,
    status: Option<String>,
    kernel: Option<Kernel>,
    images: Vec<(usize, egui::TextureHandle)>,
    image_cell: Option<usize>,
    variables: Option<Value>,
    variable_error: Option<String>,
    selected_table: usize,
    plots: Option<Vec<(usize, egui::TextureHandle)>>,
    loading_plots: Option<Receiver<Vec<(usize, egui::ColorImage)>>>,
}

struct Kernel {
    runner: Runner,
    report: tempfile::TempDir,
    pending: VecDeque<(usize, String)>,
    active: Option<usize>,
    inspecting: bool,
}

impl Notebook {
    pub(super) fn open(editor: &Editor) -> Result<Self, String> {
        let document = editor
            .active_document()
            .ok_or("Open an .ipynb file first.")?;
        if document
            .path
            .extension()
            .is_none_or(|extension| extension != "ipynb")
        {
            return Err("Open an .ipynb file first.".into());
        }
        let value: Value =
            serde_json::from_str(&document.text).map_err(|error| error.to_string())?;
        let cells = value["cells"]
            .as_array()
            .ok_or("The notebook is missing its cells array.")?;
        if value["nbformat"] != 4 || cells.len() > MAX_CELLS {
            return Err("Open an nbformat 4 notebook with at most 512 cells.".into());
        }
        let cells = cells.iter().map(|cell| text(&cell["source"])).collect();
        Ok(Self {
            path: document.path.clone(),
            revision: document.revision,
            json: value,
            cells,
            selected: 0,
            dirty: false,
            status: None,
            kernel: None,
            images: Vec::new(),
            image_cell: None,
            variables: None,
            variable_error: None,
            selected_table: 0,
            plots: None,
            loading_plots: None,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn matches(&self, editor: &Editor) -> bool {
        editor
            .active_document()
            .is_some_and(|doc| doc.path == self.path && doc.revision == self.revision)
    }

    pub(super) fn dirty(&self) -> bool {
        self.dirty
    }

    pub(super) fn running(&self) -> bool {
        self.kernel
            .as_ref()
            .is_some_and(|kernel| kernel.active.is_some() || kernel.inspecting)
    }

    pub(super) fn save(
        &mut self,
        root: &Path,
        editor: &mut Editor,
        persist: Option<&egui::Context>,
    ) -> Result<(), String> {
        if self.dirty {
            if !editor
                .documents()
                .iter()
                .any(|doc| doc.path == self.path && doc.revision == self.revision)
            {
                return Err(
                    "The raw notebook changed or closed. Reopen it before applying cell edits."
                        .into(),
                );
            }
            let cells = self.json["cells"].as_array_mut().expect("validated cells");
            for (cell, source) in cells.iter_mut().zip(&self.cells) {
                cell["source"] = Value::String(source.clone());
            }
            let mut source =
                serde_json::to_string_pretty(&self.json).map_err(|error| error.to_string())?;
            source.push('\n');
            editor
                .stage_changes(root, vec![self.path.clone()], |_, _| Ok(source.clone()))
                .map_err(|error| error.to_string())?;
            if let Some(document) = editor.documents().iter().find(|doc| doc.path == self.path) {
                self.revision = document.revision;
            }
            self.dirty = false;
        }
        if let Some(ctx) = persist {
            editor
                .start_save(ctx, std::slice::from_ref(&self.path), true)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, project: &Project, editor: &mut Editor) {
        let busy = self.running();
        let mut run = None;
        let mut stage = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong(self.path.file_name().unwrap_or_default().to_string_lossy());
            if ui.button("Save Notebook").clicked() {
                self.status = Some(
                    self.save(&project.root, editor, Some(ui.ctx()))
                        .map_or_else(
                            |error| error,
                            |_| "Save requested. Check the editor status for the result.".into(),
                        ),
                );
            }
            if ui
                .add_enabled(
                    !busy && self.is_code(self.selected),
                    egui::Button::new("Run Cell"),
                )
                .clicked()
            {
                run = Some(vec![self.selected]);
            }
            if ui
                .add_enabled(
                    !busy && !self.cells.is_empty(),
                    egui::Button::new("Run All"),
                )
                .clicked()
            {
                run = Some(
                    (0..self.cells.len())
                        .filter(|&index| self.is_code(index))
                        .collect(),
                );
            }
            if ui
                .add_enabled(self.kernel.is_some(), egui::Button::new("Stop Kernel"))
                .clicked()
            {
                self.kernel = None;
                self.status = Some("Notebook kernel stopped.".into());
            }
            if busy {
                ui.spinner();
                ui.label("Running notebook cell");
            }
        });
        if let Some(cells) = run {
            let result = self.run(project, cells);
            self.status = result.err();
        }
        if let Some(status) = &self.status {
            ui.colored_label(
                if status.contains("saved") {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().error_fg_color
                },
                status,
            );
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!busy && self.cells.len() < MAX_CELLS, egui::Button::new("Add Code Cell")).clicked() {
                let mut cell = json!({"cell_type":"code", "metadata":{}, "source":"", "outputs":[], "execution_count":null});
                if self.json["nbformat_minor"].as_u64().unwrap_or_default() >= 5 {
                    let mut count = self.cells.len();
                    loop {
                        let id = format!("sill-{count}");
                        if !self.json["cells"].as_array().into_iter().flatten().any(|cell| cell["id"] == id) {
                            cell["id"] = Value::String(id);
                            break;
                        }
                        count += 1;
                    }
                }
                self.json["cells"].as_array_mut().expect("validated cells").push(cell);
                self.cells.push(String::new());
                self.selected = self.cells.len() - 1;
                self.dirty = true;
                stage = true;
            }
            egui::ComboBox::from_id_salt("notebook-cell").selected_text(format!("Cell {}", self.selected + 1)).show_ui(ui, |ui| {
                for index in 0..self.cells.len() {
                    let kind = self.json["cells"][index]["cell_type"].as_str().unwrap_or("raw");
                    ui.selectable_value(&mut self.selected, index, format!("{} · {kind}", index + 1));
                }
            });
            if ui.add_enabled(!busy && self.is_code(self.selected), egui::Button::new("Clear Output")).clicked() {
                self.json["cells"][self.selected]["outputs"] = json!([]);
                self.json["cells"][self.selected]["execution_count"] = Value::Null;
                self.dirty = true;
                stage = true;
                self.image_cell = None;
                self.plots = None;
                self.loading_plots = None;
            }
        });
        if self.image_cell != Some(self.selected) {
            self.image_cell = Some(self.selected);
            self.images = self.json["cells"][self.selected]["outputs"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .take(128)
                .filter_map(|(index, output)| {
                    let image = notebook_image(&output["data"])?;
                    Some((
                        index,
                        ui.ctx().load_texture(
                            format!("notebook-cell-{index}"),
                            image,
                            egui::TextureOptions::LINEAR,
                        ),
                    ))
                })
                .take(8)
                .collect();
        }
        egui::ScrollArea::vertical()
            .id_salt(("notebook", self.selected))
            .show(ui, |ui| {
                if let Some(source) = self.cells.get_mut(self.selected) {
                    let edit = ui.add_enabled(
                        !busy,
                        theme::text_area(source)
                            .code_editor()
                            .desired_rows(5)
                            .desired_width(f32::INFINITY)
                            .char_limit(2 * 1024 * 1024),
                    );
                    if edit.changed() {
                        self.dirty = true;
                    }
                    stage |= edit.lost_focus();
                    let cell = &self.json["cells"][self.selected];
                    for (index, output) in cell["outputs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(128)
                        .enumerate()
                    {
                        let content = match output["output_type"].as_str() {
                            Some("stream") => text(&output["text"]),
                            Some("error") => {
                                format!("{}: {}", text(&output["ename"]), text(&output["evalue"]))
                            }
                            _ => {
                                let plain = text(&output["data"]["text/plain"]);
                                if plain.is_empty() {
                                    text(&output["data"]["text/markdown"])
                                } else {
                                    plain
                                }
                            }
                        };
                        if !content.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(
                                        content.chars().take(24_000).collect::<String>(),
                                    )
                                    .monospace(),
                                )
                                .selectable(true),
                            );
                        }
                        if let Some((_, texture)) =
                            self.images.iter().find(|(output, _)| *output == index)
                        {
                            let scale =
                                (ui.available_width() / texture.size_vec2().x).clamp(0.0, 1.0);
                            ui.image((texture.id(), texture.size_vec2() * scale));
                        }
                    }
                }
            });
        if stage
            && self.dirty
            && let Err(error) = self.save(&project.root, editor, None)
        {
            self.status = Some(error);
        }
    }

    fn is_code(&self, index: usize) -> bool {
        self.json["cells"][index]["cell_type"] == "code"
    }

    fn run(&mut self, project: &Project, cells: Vec<usize>) -> Result<(), String> {
        if cells.is_empty() {
            return Ok(());
        }
        if self.kernel.is_none() {
            let report = tempfile::tempdir().map_err(|error| error.to_string())?;
            let mut config = job(
                "Notebook kernel",
                &python_command(project),
                &["-u", "-c", KERNEL],
            );
            config.args.extend([
                report
                    .path()
                    .join("result.json")
                    .to_string_lossy()
                    .into_owned(),
                self.json["metadata"]["kernelspec"]["name"]
                    .as_str()
                    .unwrap_or("python3")
                    .into(),
            ]);
            config.cwd = self.path.parent().unwrap_or(&project.root).into();
            let mut runner = Runner::default();
            runner
                .start_interactive(&project.root, &project.python.task(&config))
                .map_err(|error| error.to_string())?;
            self.kernel = Some(Kernel {
                runner,
                report,
                pending: VecDeque::new(),
                active: None,
                inspecting: false,
            });
        }
        let kernel = self.kernel.as_mut().expect("started kernel");
        kernel.pending = cells
            .into_iter()
            .map(|index| (index, self.cells[index].clone()))
            .collect();
        kernel.next()
    }

    pub(super) fn inspect_ui(&mut self, ui: &mut egui::Ui, kind: NotebookInspector) {
        if matches!(kind, NotebookInspector::Plots) {
            self.plot_inspector(ui);
            return;
        }
        let busy = self.running();
        let live = self.kernel.is_some();
        let refresh = ui
            .add_enabled(live && !busy, egui::Button::new("Refresh Variables"))
            .clicked();
        if live && !busy && (refresh || self.variables.is_none() && self.variable_error.is_none()) {
            let kernel = self.kernel.as_mut().expect("live kernel");
            match kernel.runner.send_line(r#"{"inspect":true}"#) {
                Ok(()) => {
                    kernel.inspecting = true;
                    self.variable_error = None;
                }
                Err(error) => self.variable_error = Some(error.to_string()),
            }
        }
        if !live {
            ui.label("Run a notebook cell to inspect its Python kernel.");
        } else if busy {
            ui.spinner();
        }
        if let Some(error) = &self.variable_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some(values) = self.variables.as_ref().and_then(Value::as_array) else {
            return;
        };
        if matches!(kind, NotebookInspector::Variables) {
            if values.is_empty() {
                ui.label("The current kernel has no user variables.");
            }
            egui::ScrollArea::both().show(ui, |ui| {
                egui::Grid::new("notebook-variable-list")
                    .striped(true)
                    .show(ui, |ui| {
                        ui.strong("Name");
                        ui.strong("Type");
                        ui.strong("Value");
                        ui.end_row();
                        for value in values {
                            ui.monospace(text(&value["name"]));
                            ui.label(text(&value["type"]));
                            ui.monospace(cell(&value["summary"]));
                            ui.end_row();
                        }
                    });
            });
        } else {
            let available = values
                .iter()
                .enumerate()
                .filter(|(_, row)| row["columns"].is_array())
                .collect::<Vec<_>>();
            if available.is_empty() {
                ui.label("No supported table-like variables are available.");
                return;
            }
            if !available
                .iter()
                .any(|(index, _)| *index == self.selected_table)
            {
                self.selected_table = available[0].0;
            }
            egui::ComboBox::from_id_salt("notebook-variable-data")
                .selected_text(text(&values[self.selected_table]["name"]))
                .show_ui(ui, |ui| {
                    for (index, row) in available {
                        ui.selectable_value(&mut self.selected_table, index, text(&row["name"]));
                    }
                });
            let table = &values[self.selected_table];
            let columns = table["columns"].as_array().map_or(0, Vec::len);
            ui.label("Showing up to 30 rows and 12 columns.");
            egui::ScrollArea::both().show(ui, |ui| {
                egui::Grid::new("notebook-data-sample")
                    .striped(true)
                    .show(ui, |ui| {
                        for column in table["columns"].as_array().into_iter().flatten() {
                            ui.strong(cell(column));
                        }
                        ui.end_row();
                        for data in table["rows"].as_array().into_iter().flatten() {
                            for index in 0..columns {
                                ui.monospace(data.get(index).map(cell).unwrap_or_default());
                            }
                            ui.end_row();
                        }
                    });
            });
        }
    }

    fn plot_inspector(&mut self, ui: &mut egui::Ui) {
        if self.plots.is_none() && self.loading_plots.is_none() {
            let images = self.json["cells"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .flat_map(|(index, cell)| {
                    cell["outputs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(move |output| {
                            let data = &output["data"];
                            (!data["image/png"].is_null() || !data["image/jpeg"].is_null())
                                .then(|| (index, data.clone()))
                        })
                })
                .take(8)
                .collect::<Vec<_>>();
            let (sender, receiver) = mpsc::sync_channel(1);
            let repaint = ui.ctx().clone();
            let viewport = repaint.viewport_id();
            let worker = std::thread::Builder::new()
                .name("sill-notebook-plots".into())
                .spawn(move || {
                    let plots = images
                        .into_iter()
                        .filter_map(|(index, data)| {
                            notebook_image(&data).map(|image| (index, image))
                        })
                        .collect();
                    let _ = sender.send(plots);
                    repaint.request_repaint_of(viewport);
                });
            if worker.is_ok() {
                self.loading_plots = Some(receiver);
            } else {
                self.plots = Some(Vec::new());
            }
        }
        if let Some(result) =
            self.loading_plots
                .as_ref()
                .and_then(|pending| match pending.try_recv() {
                    Ok(images) => Some(images),
                    Err(TryRecvError::Disconnected) => Some(Vec::new()),
                    Err(TryRecvError::Empty) => None,
                })
        {
            self.loading_plots = None;
            self.plots = Some(
                result
                    .into_iter()
                    .enumerate()
                    .map(|(sequence, (cell, image))| {
                        (
                            cell,
                            ui.ctx().load_texture(
                                format!("notebook-plot-{sequence}"),
                                image,
                                egui::TextureOptions::LINEAR,
                            ),
                        )
                    })
                    .collect(),
            );
        }
        if let Some(plots) = &self.plots {
            if plots.is_empty() {
                ui.label("The notebook has no saved PNG or JPEG plot output.");
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (index, texture) in plots {
                    if ui.button(format!("Cell {}", index + 1)).clicked() {
                        self.selected = *index;
                    }
                    let ratio = (ui.available_width() / texture.size_vec2().x).clamp(0.0, 1.0);
                    ui.image((texture.id(), texture.size_vec2() * ratio));
                }
            });
        } else {
            ui.spinner();
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Some(kernel) = &mut self.kernel else {
            return;
        };
        kernel.runner.poll();
        if !kernel.runner.is_running() {
            self.status = Some(format!(
                "Notebook kernel stopped. Install jupyter-client and ipykernel in the project interpreter. {}",
                kernel
                    .runner
                    .output()
                    .trim()
                    .chars()
                    .take(2000)
                    .collect::<String>()
            ));
            self.kernel = None;
            return;
        }
        if kernel.inspecting {
            let path = kernel.report.path().join("inspect.json");
            if let Ok(result) = fs::read_to_string(&path) {
                let _ = fs::remove_file(path);
                kernel.inspecting = false;
                match serde_json::from_str::<Value>(&result) {
                    Ok(value) if value["variables"].is_array() => {
                        self.variables = Some(value["variables"].clone())
                    }
                    Ok(value) => self.variable_error = Some(text(&value["error"])),
                    Err(error) => self.variable_error = Some(error.to_string()),
                }
            }
        }
        if let Some(index) = kernel.active {
            let path = kernel.report.path().join("result.json");
            if let Ok(result) = fs::read_to_string(&path) {
                let _ = fs::remove_file(path);
                kernel.active = None;
                match serde_json::from_str::<Value>(&result) {
                    Ok(result) if result["error"].is_null() => {
                        let failed = result["outputs"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|output| output["output_type"] == "error");
                        self.json["cells"][index]["outputs"] = result["outputs"].clone();
                        self.json["cells"][index]["execution_count"] =
                            result["execution_count"].clone();
                        self.dirty = true;
                        self.variables = None;
                        self.variable_error = None;
                        self.plots = None;
                        self.loading_plots = None;
                        if self.image_cell == Some(index) {
                            self.image_cell = None;
                        }
                        if failed {
                            kernel.pending.clear();
                            self.selected = index;
                            self.status = Some("Cell failed. Inspect its output below.".into());
                        } else if let Err(error) = kernel.next() {
                            self.status = Some(error);
                        }
                    }
                    Ok(result) => {
                        kernel.pending.clear();
                        self.status = Some(text(&result["error"]));
                    }
                    Err(error) => {
                        kernel.pending.clear();
                        self.status = Some(format!("Couldn’t read cell output. {error}"));
                    }
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(if kernel.active.is_some() {
            45
        } else {
            500
        }));
    }
}

impl Kernel {
    fn next(&mut self) -> Result<(), String> {
        if let Some((index, source)) = self.pending.pop_front() {
            self.runner
                .send_line(&json!({"source": source}).to_string())
                .map_err(|error| error.to_string())?;
            self.active = Some(index);
        }
        Ok(())
    }
}

fn text(value: &Value) -> String {
    value.as_str().map_or_else(
        || {
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect()
        },
        str::to_owned,
    )
}

fn cell(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn notebook_image(data: &Value) -> Option<egui::ColorImage> {
    let (value, format) = if !data["image/png"].is_null() {
        (&data["image/png"], image::ImageFormat::Png)
    } else if !data["image/jpeg"].is_null() {
        (&data["image/jpeg"], image::ImageFormat::Jpeg)
    } else {
        return None;
    };
    let value = text(value);
    if value.len() > 2 * 1024 * 1024 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value)
        .ok()?;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(20 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    ))
}
