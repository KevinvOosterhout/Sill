#[derive(Default)]
pub(super) struct TextureUpdates(egui::TexturesDelta);

impl egui::Plugin for TextureUpdates {
    fn debug_name(&self) -> &'static str {
        "Native texture updates"
    }

    fn output_hook(&mut self, output: &mut egui::FullOutput) {
        // A parent can retain a discarded pass's deltas until after its immediate
        // children paint. Queue each pass in completion order so an old atlas
        // upload cannot overwrite one that a child has already used.
        self.0.append(std::mem::take(&mut output.textures_delta));
    }
}

impl TextureUpdates {
    pub(super) fn take(ctx: &egui::Context) -> egui::TexturesDelta {
        std::mem::take(&mut ctx.plugin::<Self>().lock().0)
    }
}

#[cfg(all(test, feature = "default_fonts"))]
mod tests {
    use super::*;
    use egui::{ViewportBuilder, ViewportId, ViewportInfo};

    #[test]
    fn immediate_viewport_uploads_atlas_updates_in_pass_order() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        ctx.add_plugin(TextureUpdates::default());

        egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
            let mut input = egui::RawInput {
                viewport_id: viewport.ids.this,
                ..Default::default()
            };
            input
                .viewports
                .insert(viewport.ids.this, ViewportInfo::default());

            let output = ctx.run(input, |ctx| (viewport.viewport_ui_cb)(ctx));
            assert!(output.textures_delta.is_empty());

            let updates = TextureUpdates::take(ctx);
            let heights: Vec<_> = updates
                .set
                .iter()
                .filter(|(id, delta)| *id == egui::TextureId::default() && delta.pos.is_none())
                .map(|(_, delta)| delta.image.height())
                .collect();
            assert_eq!(heights.len(), 2);
            assert!(heights[0] < heights[1]);
            assert_eq!(heights[1], ctx.fonts(|fonts| fonts.font_image_size()[1]));
        });

        let output = ctx.run(egui::RawInput::default(), |ctx| {
            if ctx.current_pass_index() == 0 {
                egui::CentralPanel::default().show(ctx, |ui| ui.label("Parent"));
                ctx.request_discard("run another parent pass");
            } else {
                ctx.show_viewport_immediate(
                    ViewportId::from_hash_of("child"),
                    ViewportBuilder::default(),
                    |ctx, _| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.label(egui::RichText::new("Child").size(128.0));
                        });
                    },
                );
            }
        });
        assert_eq!(output.platform_output.num_completed_passes, 2);
        assert!(output.textures_delta.is_empty());
        assert!(TextureUpdates::take(&ctx).is_empty());
    }
}
