//! Native benchmark for scripts/benchmark-renderers.py. Only edits generated files.
use super::Sill;
use eframe::egui;
use std::{fs, time::Instant};

const WARMUP: usize = 45;
const FRAMES: usize = 180;

pub(crate) fn run(mut options: eframe::NativeOptions) -> eframe::Result {
    if std::env::var_os("SILL_CONFIG_DIR").is_none() {
        return Err(eframe::Error::AppCreation(
            "Use scripts/benchmark-renderers.py to isolate benchmark preferences.".into(),
        ));
    }
    let dir = tempfile::tempdir().map_err(|e| eframe::Error::AppCreation(e.into()))?;
    let root = dir.path().join("Renderer benchmark");
    let source = (0..2000)
        .map(|n| format!("pub fn example_{n}() -> usize {{ {n} + 42 }}\n"))
        .collect::<String>();
    fs::create_dir(&root).map_err(|e| eframe::Error::AppCreation(e.into()))?;
    for n in 0..100 {
        fs::write(root.join(format!("module_{n}.rs")), &source)
            .map_err(|e| eframe::Error::AppCreation(e.into()))?;
    }

    // Keep generated projects out of the user's keyboard focus.
    options.viewport.active = Some(false);
    options.event_loop_builder = Some(Box::new(|builder| {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(false);
    }));
    if let Ok(value) = std::env::var("SILL_BENCH_LATENCY") {
        let latency: u32 = value.parse().expect("latency must be 1 or 2");
        assert!((1..=2).contains(&latency));
        options.wgpu_options.desired_maximum_frame_latency = Some(latency);
    }
    let idle = std::env::var_os("SILL_BENCH_IDLE").is_some();
    let extra = std::env::var_os("SILL_BENCH_SECOND_WINDOW").is_some();
    let second = dir.path().join("Background project");
    if extra {
        fs::create_dir(&second).map_err(|e| eframe::Error::AppCreation(e.into()))?;
        fs::write(second.join("background.rs"), &source)
            .map_err(|e| eframe::Error::AppCreation(e.into()))?;
    }
    eframe::run_native(
        "Sill renderer benchmark",
        options,
        Box::new(move |cc| {
            let backend = if let Some(state) = &cc.wgpu_render_state {
                let info = state.adapter.get_info();
                assert_eq!(info.backend, wgpu::Backend::Metal);
                eprintln!("Metal adapter: {}", info.name);
                "metal"
            } else {
                assert!(cc.gl.is_some());
                "opengl"
            };
            let ctx = &cc.egui_ctx;
            let mut app = Sill::new(ctx, vec![]);
            if extra {
                app.open_project(&second, ctx);
                app.workspaces[0]
                    .editor
                    .open(&second.join("background.rs"))?;
            }
            app.open_project(&root, ctx);
            let workspace = app.workspaces.last_mut().unwrap();
            for n in 0..12 {
                workspace
                    .editor
                    .open(&root.join(format!("module_{n}.rs")))?;
            }
            workspace.editor.focus();
            ctx.add_plugin(BenchInput {
                project: workspace.viewport_id(),
                trace: std::env::var_os("SILL_BENCH_TRACE").is_some(),
                event: None,
            });
            Ok(Box::new(Benchmark {
                app,
                backend,
                idle,
                done: false,
                frame: 0,
                last: Instant::now(),
                cpu: 0.,
                intervals: vec![],
                original_len: source.len(),
                initial_y: 0.,
            }))
        }),
    )
}

pub(super) struct BenchInput {
    trace: bool,
    project: egui::ViewportId,
    event: Option<egui::Event>,
}

impl egui::Plugin for BenchInput {
    fn debug_name(&self) -> &'static str {
        "Renderer benchmark"
    }

    fn on_begin_pass(&mut self, ctx: &egui::Context) {
        if self.trace
            && (46..180).contains(&ctx.cumulative_pass_nr())
            && ctx.viewport_id() != egui::ViewportId::ROOT
        {
            eprintln!(
                "{:.4} {:?} focused={} immediate={} causes={:?}",
                ctx.input(|i| i.time),
                ctx.viewport_id(),
                ctx.input(|i| i.focused),
                ctx.requested_repaint_last_pass(),
                ctx.repaint_causes()
            );
        }
    }

    fn input_hook(&mut self, input: &mut egui::RawInput) {
        // Keep focus and input deterministic even if another application
        // is active. Native window close requests remain available.
        input.events.clear();
        input.dropped_files.clear();
        input.hovered_files.clear();
        input.modifiers = Default::default();
        input.focused = input.viewport_id == self.project;
        for (id, info) in &mut input.viewports {
            info.focused = Some(*id == self.project);
        }
        if input.viewport_id == self.project
            && let Some(event) = self.event.take()
        {
            input
                .events
                .push(egui::Event::PointerMoved(egui::pos2(650., 400.)));
            input.events.push(event);
        }
    }
}

struct Benchmark {
    app: Sill,
    idle: bool,
    done: bool,
    backend: &'static str,
    frame: usize,
    last: Instant,
    cpu: f64,
    intervals: Vec<f64>,
    original_len: usize,
    initial_y: f32,
}

fn usage() -> (f64, i64) {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage initializes the complete struct on success.
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let r = unsafe { usage.assume_init() };
    let ms = |t: libc::timeval| t.tv_sec as f64 * 1000. + t.tv_usec as f64 / 1000.;
    (ms(r.ru_utime) + ms(r.ru_stime), r.ru_maxrss)
}

impl eframe::App for Benchmark {
    // One hook per root frame, including the project paint and both presents in
    // the interval. Discarded egui layout passes do not count as extra frames.
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let now = Instant::now();
        if self.idle && self.frame >= WARMUP {
            if self.frame == WARMUP {
                self.last = now;
                self.cpu = usage().0;
            }
            self.frame += 1;
            return;
        }
        if self.frame > WARMUP && self.frame <= WARMUP + 2 * FRAMES {
            self.intervals.push((now - self.last).as_secs_f64() * 1000.);
        }
        self.last = now;
        let doc = self
            .app
            .workspaces
            .last()
            .unwrap()
            .editor
            .active_document()
            .unwrap();
        if self.frame == WARMUP {
            self.cpu = usage().0;
        }
        if self.intervals.len() == FRAMES {
            let (cpu, peak) = usage();
            let typing = self.frame == WARMUP + FRAMES;
            if typing {
                assert_eq!(doc.text.len(), self.original_len + FRAMES);
                self.initial_y = doc.caret_anchor.y;
            } else {
                assert!(
                    self.initial_y - doc.caret_anchor.y > 1000.,
                    "editor did not scroll"
                );
            }
            self.intervals.sort_by(f64::total_cmp);
            let median = (self.intervals[FRAMES / 2 - 1] + self.intervals[FRAMES / 2]) / 2.;
            let project = &input.viewports[&self.app.workspaces.last().unwrap().viewport_id()];
            println!(
                "{}",
                serde_json::json!({
                    "renderer": self.backend, "workload": if typing { "typing" } else { "scrolling" },
                    "frames": FRAMES, "scale": project.native_pixels_per_point,
                    "size": project.inner_rect.map(|r| [r.width(), r.height()]),
                    "median_ms": median, "p95_ms": self.intervals[FRAMES * 95 / 100 - 1],
                    "cpu_ms": (cpu - self.cpu) / FRAMES as f64, "peak_mib": peak as f64 / 1048576.,
                })
            );
            self.cpu = cpu;
            self.intervals.clear();
        }
        if (WARMUP..WARMUP + 2 * FRAMES).contains(&self.frame) {
            ctx.plugin::<BenchInput>().lock().event = Some(if self.frame < WARMUP + FRAMES {
                egui::Event::Text("x".into())
            } else {
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -48.),
                    modifiers: egui::Modifiers::NONE,
                }
            });
        }
        self.frame += 1;
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.idle && self.frame > WARMUP {
            let duration = std::time::Duration::from_secs(8);
            let elapsed = self.last.elapsed();
            if elapsed >= duration {
                if !self.done {
                    self.done = true;
                    assert_eq!(
                        self.app
                            .workspaces
                            .last()
                            .unwrap()
                            .editor
                            .active_document()
                            .unwrap()
                            .text
                            .len(),
                        self.original_len
                    );
                    println!(
                        "{}",
                        serde_json::json!({
                            "workload": "idle", "renderer":self.backend, "seconds":elapsed.as_secs_f64(),
                            "frames":self.frame-WARMUP-1, "cpu_percent":(usage().0-self.cpu)/10./elapsed.as_secs_f64(),
                        })
                    );
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                self.app.update(ctx, frame);
                ctx.request_repaint_after(
                    duration - elapsed
                        + ctx.input(|i| std::time::Duration::from_secs_f32(i.predicted_dt)),
                );
            }
        } else if self.frame > WARMUP + 2 * FRAMES {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.app.update(ctx, frame);
            ctx.request_repaint();
        }
    }
}
