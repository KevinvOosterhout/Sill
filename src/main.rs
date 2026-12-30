#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod artwork;
mod cargo_tools;
mod debugger;
mod editing;
mod editor;
mod file_browser;
mod git;
mod history;
mod icons;
mod inline_diff;
mod intelligence;
mod lsp;
mod modifier_gesture;
mod project;
mod python;
mod runner;
mod search;
mod terminal;
mod test_discovery;
mod test_results_view;
mod testing;
mod theme;
mod tool_window;
mod workspace;

use eframe::egui;
use modifier_gesture::{GestureEvents, GestureHandler};
use std::path::PathBuf;

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1).peekable();
    if args
        .peek()
        .is_some_and(|arg| arg == terminal::ISOLATED_PROGRAM_ARG)
    {
        args.next();
        terminal::run_isolated_program(args);
    }
    let paths: Vec<_> = args.map(PathBuf::from).collect();
    #[cfg(all(target_os = "macos", feature = "renderer-bench"))]
    if paths == [PathBuf::from("--benchmark-renderer")] {
        return app::renderer_bench::run(native_options());
    }
    let options = native_options();
    let mut event_loop = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        event_loop.with_default_menu(false);
    }
    let event_loop = event_loop.build()?;
    let gestures = GestureEvents::default();
    let app_gestures = gestures.clone();
    let native = eframe::create_native(
        "Sill",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "macos")]
            {
                app::macos_windows::set_dock_icon();
                workspace::native_menu::install(&cc.egui_ctx);
                cc.egui_ctx
                    .send_viewport_cmd(egui::ViewportCommand::Title("Sill — Projects".into()));
            }
            let mut app = app::Sill::new(&cc.egui_ctx, paths);
            app.set_gestures(app_gestures);
            Ok(Box::new(app))
        }),
        &event_loop,
    );
    event_loop.run_app(&mut GestureHandler::new(native, gestures))?;
    Ok(())
}

fn native_options() -> eframe::NativeOptions {
    #[cfg(target_os = "macos")]
    let renderer = std::env::var("SILL_RENDERER").ok();
    // Let macOS use the native bundle icon and supply the other desktops
    // with an icon even when started from the command line.
    #[cfg(target_os = "macos")]
    let icon = egui::IconData::default();
    #[cfg(not(target_os = "macos"))]
    let icon = eframe::icon_data::from_png_bytes(include_bytes!(
        "../assets/Sill.icon/Assets/sill-icon.png"
    ))
    .unwrap_or_default();
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(if cfg!(target_os = "macos") {
                // eframe also uses the initial title as the application menu name.
                "Sill"
            } else {
                "Sill — Projects"
            })
            .with_icon(icon)
            .with_inner_size([840.0, 510.0])
            .with_min_inner_size([510.0, 360.0]),
        #[cfg(target_os = "macos")]
        renderer: mac_renderer(renderer.as_deref()),
        #[cfg(target_os = "macos")]
        wgpu_options: metal_options(),
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
fn mac_renderer(name: Option<&str>) -> eframe::Renderer {
    match name {
        Some("opengl") => eframe::Renderer::Glow,
        None | Some("metal") => eframe::Renderer::Wgpu,
        Some(value) => {
            eprintln!("Unknown SILL_RENDERER={value:?}. Use metal or opengl. Starting with Metal.");
            eframe::Renderer::Wgpu
        }
    }
}

#[cfg(target_os = "macos")]
fn metal_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{SurfaceErrorAction, WgpuConfiguration, WgpuSetupCreateNew};

    let mut setup = WgpuSetupCreateNew::default();
    setup.instance_descriptor.backends = wgpu::Backends::METAL;
    WgpuConfiguration {
        wgpu_setup: setup.into(),
        on_surface_error: std::sync::Arc::new(|error| match error {
            wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated => {
                SurfaceErrorAction::RecreateSurface
            }
            _ => {
                eprintln!(
                    "Metal skipped a frame ({error}). If this persists, restart with SILL_RENDERER=opengl."
                );
                SurfaceErrorAction::SkipFrame
            }
        }),
        ..Default::default()
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn mac_defaults_to_metal_and_can_still_use_opengl() {
    use eframe::egui_wgpu::{SurfaceErrorAction, WgpuSetup};
    assert_eq!(mac_renderer(None), eframe::Renderer::Wgpu);
    assert_eq!(mac_renderer(Some("metal")), eframe::Renderer::Wgpu);
    assert_eq!(mac_renderer(Some("opengl")), eframe::Renderer::Glow);
    let options = metal_options();
    let WgpuSetup::CreateNew(setup) = options.wgpu_setup else {
        panic!("expected a new Metal device");
    };
    assert_eq!(setup.instance_descriptor.backends, wgpu::Backends::METAL);
    for error in [wgpu::SurfaceError::Lost, wgpu::SurfaceError::Outdated] {
        assert!(matches!(
            (options.on_surface_error)(error),
            SurfaceErrorAction::RecreateSurface
        ));
    }
}
