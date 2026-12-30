use block2::RcBlock;
use eframe::egui;
use objc2::{
    Message,
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSWindowDidChangeBackingPropertiesNotification, NSWorkspace, NSWorkspaceDidWakeNotification,
    NSWorkspaceScreensDidWakeNotification,
};
use objc2_foundation::{NSNotificationCenter, NSNotificationName};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

struct Observer {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: This center issued the token and both are still retained.
        unsafe { self.center.removeObserver((*self.token).as_ref()) };
    }
}

#[derive(Default)]
pub(super) struct DisplayRefresh {
    pending: Arc<AtomicBool>,
    observers: Vec<Observer>,
}

impl DisplayRefresh {
    pub(super) fn observe(&mut self, ctx: &egui::Context) {
        self.observe_centers(
            ctx,
            &NSWorkspace::sharedWorkspace().notificationCenter(),
            &NSNotificationCenter::defaultCenter(),
        );
    }

    fn observe_centers(
        &mut self,
        ctx: &egui::Context,
        workspace: &NSNotificationCenter,
        windows: &NSNotificationCenter,
    ) {
        // SAFETY: These notification names are immutable AppKit constants.
        unsafe {
            self.listen(ctx, workspace, NSWorkspaceDidWakeNotification);
            self.listen(ctx, workspace, NSWorkspaceScreensDidWakeNotification);
            self.listen(ctx, windows, NSWindowDidChangeBackingPropertiesNotification);
        }
    }

    fn listen(
        &mut self,
        ctx: &egui::Context,
        center: &NSNotificationCenter,
        name: &NSNotificationName,
    ) {
        let pending = self.pending.clone();
        let ctx = ctx.clone();
        let callback = RcBlock::new(move |_| {
            if !pending.swap(true, Ordering::Relaxed) {
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        });
        // SAFETY: No object or queue constraint. Only thread-safe state is captured.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &callback)
        };
        self.observers.push(Observer {
            center: center.retain(),
            token,
        });
    }

    pub(super) fn refresh_if_needed(&self, ctx: &egui::Context) {
        if !self.pending.swap(false, Ordering::Relaxed) {
            return;
        }

        // A redraw normally uploads only new glyphs. Restore the entire shared
        // atlas before the first project paints, keeping custom fonts and layouts.
        super::repaint_projects(ctx);
        let image = ctx.fonts(|fonts| fonts.image());
        ctx.tex_manager().write().set(
            egui::TextureId::default(),
            egui::epaint::ImageDelta::full(image, egui::epaint::TextureAtlas::texture_options()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_restores_the_shared_atlas_once_before_project_paint() {
        let ctx = egui::Context::default();
        let workspace = NSNotificationCenter::new();
        let windows = NSNotificationCenter::new();
        let mut refresh = DisplayRefresh::default();
        refresh.observe_centers(&ctx, &workspace, &windows);

        let project = egui::ViewportId::from_hash_of("project");
        let frame = || {
            // Project windows run a nested pass and paint before the launcher.
            ctx.begin_pass(Default::default());
            refresh.refresh_if_needed(&ctx);
            let mut input = egui::RawInput {
                viewport_id: project,
                ..Default::default()
            };
            input.viewports.insert(project, Default::default());
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| ui.label("No file open"));
            });
            assert!(ctx.end_pass().textures_delta.is_empty());
            output.textures_delta
        };
        let _ = frame();
        let _ = frame();
        assert!(frame().is_empty());
        let original = ctx.fonts(|fonts| fonts.image());
        let check_refresh = || {
            assert!(ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));
            let updates = frame();
            let [(id, update)] = updates.set.as_slice() else {
                panic!("expected exactly one texture upload");
            };
            assert_eq!(*id, egui::TextureId::default());
            assert!(update.pos.is_none());
            let egui::ImageData::Color(image) = &update.image;
            assert_eq!(image.as_ref(), &original);
            assert!(frame().is_empty());
            assert!(frame().is_empty());
        };

        // SAFETY: Post only to isolated test centers with no sender.
        unsafe {
            workspace.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
            workspace.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
            check_refresh();
            workspace.postNotificationName_object(NSWorkspaceScreensDidWakeNotification, None);
            check_refresh();
            windows
                .postNotificationName_object(NSWindowDidChangeBackingPropertiesNotification, None);
            check_refresh();

            drop(refresh);
            workspace.postNotificationName_object(NSWorkspaceDidWakeNotification, None);
            assert!(!ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));
        }
    }
}
