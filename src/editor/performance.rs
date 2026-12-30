//! Exercise the real editor widget without the window system or presentation.
use super::*;

#[test]
#[ignore = "large-file release benchmark"]
fn editing_matrix() -> io::Result<()> {
    use std::time::Instant;
    let dir = tempfile::tempdir()?;
    for (extension, pattern) in [
        ("rs", "fn f#() {g();}"),
        ("ts", "let x# = f();"),
        ("py", "x# = f(42)"),
        ("vue", "<p>{{x#}}</p>"),
    ] {
        for lines in [2000, 20000, 50000] {
            let path = dir.path().join(format!("large.{extension}"));
            let source: String = (0..lines)
                .map(|i| pattern.replace('#', &i.to_string()) + "\n")
                .collect();
            fs::write(&path, &source)?;
            let ctx = egui::Context::default();
            crate::theme::apply_style(&ctx);
            let mut editor = Editor::default();
            editor.open(&path)?;
            editor.focus();
            let frame = |editor: &mut Editor, event: Option<egui::Event>| {
                let start = Instant::now();
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1130., 750.),
                    )),
                    events: std::iter::once(egui::Event::PointerMoved(egui::pos2(600., 400.)))
                        .chain(event)
                        .collect(),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.ui(ui, dir.path(), &[], &[], Default::default());
                    });
                });
                std::hint::black_box(ctx.tessellate(output.shapes, output.pixels_per_point));
                start.elapsed().as_secs_f64() * 1000.
            };
            let first = frame(&mut editor, None);
            for _ in 0..3 {
                frame(&mut editor, None);
            }
            let mut median = |event: egui::Event| {
                let mut times: Vec<_> = (0..11)
                    .map(|_| frame(&mut editor, Some(event.clone())))
                    .collect();
                times.sort_by(f64::total_cmp);
                times[5]
            };
            let typing = median(egui::Event::Text("x".into()));
            let scrolling = median(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -48.),
                modifiers: Default::default(),
            });
            let doc = editor.active_document().unwrap();
            assert_eq!(doc.text.len(), source.len() + 11);
            assert!(doc.views[0].scroll.unwrap().y > 100.);
            eprintln!(
                "matrix {extension} {lines} first={first:.2} typing={typing:.2} scroll={scrolling:.2}"
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
#[ignore = "100,000 files, two PTYs and two local stdio language servers"]
fn measure_busy_project() -> io::Result<()> {
    use std::time::{Duration, Instant};
    // Deterministic peers exercise the production LSP transport and document sync without
    // installing servers or measuring the host's toolchain and network availability.
    const SERVER: &str = r#"
import json, sys
stream = sys.stdin.buffer
while True:
    header = stream.readline()
    if not header: break
    n = int(header.split(b':')[1])
    while stream.readline().strip(): pass
    msg = json.loads(stream.read(n))
    if 'id' in msg:
        body = {'id':msg['id'],'result':{'capabilities':{'textDocumentSync':1,'hoverProvider':True}}}
    elif msg.get('method') in ['textDocument/didOpen','textDocument/didChange']:
        doc = msg['params']['textDocument']
        body = {'method':'textDocument/publishDiagnostics','params':{'uri':doc['uri'],'version':doc['version'],'diagnostics':[]}}
    else: continue
    body['jsonrpc'] = '2.0'
    data = json.dumps(body).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n'%len(data)+data)
    sys.stdout.buffer.flush()
"#;
    let project = tempfile::tempdir()?;
    let root = project.path().canonicalize()?;
    let mut setup = Editor::default();
    for dir in 0..100 {
        let folder = root.join(format!("pkg{dir}"));
        fs::create_dir(&folder)?;
        for n in 0..1000 {
            let path = folder.join(format!(
                "module{n}.{}",
                if n % 2 == 0 { "rs" } else { "py" }
            ));
            if dir == 0 && n < 50 {
                fs::write(
                    &path,
                    if n % 2 == 0 {
                        "fn test() { f(); }\n"
                    } else {
                        "def test(): f()\n"
                    }
                    .repeat(2000),
                )?;
                setup.open(&path)?;
            } else {
                File::create(path)?;
            }
        }
    }
    let saved = setup.session(&root);
    drop(setup);
    let ctx = egui::Context::default();
    crate::theme::apply_style(&ctx);
    let start = Instant::now();
    let _project = crate::project::Project::open(&root)?;
    let mut editor = Editor::default();
    editor.restore_session(saved.prepare(&root));
    let tabs = editor.switcher_tabs();
    assert_eq!(tabs.len(), 50);
    let mut client = crate::lsp::client::Client::new(root.clone());
    client.benchmark_servers(SERVER);
    let frame = |editor: &mut Editor,
                 client: &mut crate::lsp::client::Client,
                 event: Option<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1130., 750.),
            )),
            events: std::iter::once(egui::Event::PointerMoved(egui::pos2(600., 400.)))
                .chain(event)
                .collect(),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            client.sync(editor, ctx);
            client.poll(editor, ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.ui(ui, &root, &[], &[], Default::default());
            });
        });
        std::hint::black_box(ctx.tessellate(output.shapes, output.pixels_per_point));
    };
    editor.focus();
    frame(&mut editor, &mut client, None);
    let startup = start.elapsed();
    let first = crate::terminal::benchmark_output(&root, &ctx)?;
    let second = crate::terminal::benchmark_output(&root, &ctx)?;
    let wait = Instant::now();
    while !(first()
        && second()
        && ["rust", "python"]
            .iter()
            .all(|key| client.supported(key, "hoverProvider")))
    {
        assert!(
            wait.elapsed() < Duration::from_secs(10),
            "Fixture startup failed: {}, {}",
            client.status(Some("rust")),
            client.status(Some("python"))
        );
        frame(&mut editor, &mut client, None);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut scan = Duration::ZERO;
    let mut times = [Vec::new(), Vec::new(), Vec::new()];
    let initial = editor.active_document().unwrap().text.len();
    for (phase, samples) in times.iter_mut().enumerate() {
        let index_root = root.clone();
        let index = std::thread::spawn(move || {
            let start = Instant::now();
            let count = crate::search::Search::benchmark_index(&index_root);
            (count, start.elapsed())
        });
        for i in 0..50 {
            let start = Instant::now();
            let event = match phase {
                0 => Some(egui::Event::Text("x".into())),
                1 => Some(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -48.),
                    modifiers: egui::Modifiers::NONE,
                }),
                _ => {
                    assert!(editor.activate_tab(&tabs[(i + 1) % tabs.len()]));
                    None
                }
            };
            frame(&mut editor, &mut client, event);
            samples.push(start.elapsed());
        }
        let (count, elapsed) = index.join().unwrap();
        assert_eq!(count, 100_000);
        scan = scan.max(elapsed);
        if phase == 0 {
            assert_eq!(editor.active_document().unwrap().text.len(), initial + 50);
        }
        if phase == 1 {
            assert!(editor.active_document().unwrap().views[0].scroll.unwrap().y > 100.);
        }
    }
    assert!(first() && second());
    eprintln!("100k files / 50 restored tabs: startup {startup:?}, slowest index {scan:?}");
    assert!(startup < Duration::from_secs(2) && scan < Duration::from_secs(5));
    for ((name, limit), mut samples) in [("typing", 40), ("scroll", 25), ("tab switch", 125)]
        .into_iter()
        .zip(times)
    {
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        eprintln!("{name} median {:?} p95 {p95:?}", samples[24]);
        assert!(
            p95 < Duration::from_millis(limit),
            "{name} p95 regression {p95:?}"
        );
    }
    Ok(())
}
