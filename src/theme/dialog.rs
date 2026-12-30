use super::{CONTROL_GAP, CONTROL_HEIGHT};
use eframe::egui::{self, Align, Context, Frame, Id, Layout, Margin, RichText, Ui};

const INSET: i8 = 20;
const VIEWPORT_GAP: f32 = 12.0;
const VIEWPORT_INSETS: f32 = 2.0 * (INSET as f32 + 1.0 + VIEWPORT_GAP);

pub fn show<T>(
    ctx: &Context,
    id: Id,
    width: f32,
    content: impl FnOnce(&mut Ui) -> T,
) -> egui::ModalResponse<T> {
    let width = width.min((ctx.content_rect().width() - VIEWPORT_INSETS).max(0.0));
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).default_width(width + 2.0 * f32::from(INSET)))
        .frame(frame(ctx))
        .show(ctx, |ui| {
            ui.set_width(width);
            spacing(ui);
            content(ui)
        })
}

/// Expand Search Everywhere over the toolbar, leaving the other search dialogs centered.
pub(crate) fn search<T>(
    ctx: &Context,
    id: Id,
    width: f32,
    toolbar: bool,
    content: impl FnOnce(&mut Ui) -> T,
) -> egui::ModalResponse<T> {
    if !toolbar {
        return show(ctx, id, width, content);
    }
    // Keep the macOS window controls clear when the project window is narrow.
    let inset = if cfg!(target_os = "macos") {
        2.0 * 80.0 / ctx.zoom_factor() + 16.0
    } else {
        VIEWPORT_INSETS
    };
    let width = width.min((ctx.content_rect().width() - inset).max(0.0));
    let area = egui::Modal::default_area(id)
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 4.0))
        .default_width(width + 16.0);
    egui::Modal::new(id)
        .area(area)
        .frame(
            frame(ctx)
                .inner_margin(Margin::same(7))
                .fill(super::colors(ctx).panel),
        )
        .backdrop_color(egui::Color32::from_black_alpha(35))
        .show(ctx, |ui| {
            ui.set_width(width);
            spacing(ui);
            content(ui)
        })
}

pub fn frame(ctx: &Context) -> Frame {
    Frame::window(&ctx.style()).inner_margin(Margin::same(INSET))
}

pub fn spacing(ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    spacing.item_spacing = egui::Vec2::splat(CONTROL_GAP);
    spacing.button_padding = egui::vec2(12.0, 4.0);
    spacing.interact_size.y = CONTROL_HEIGHT;
}

pub fn heading(ui: &mut Ui, title: impl Into<RichText>) {
    ui.label(title.into().size(18.0).strong());
    ui.add_space(4.0);
}

pub fn header(ui: &mut Ui, title: &str) -> bool {
    header_with_close(ui, title, |ui| {
        crate::icons::toolbar(ui, true, crate::icons::Icon::Close, "Close").clicked()
    })
}

pub(crate) fn search_header(ui: &mut Ui, title: &str) -> bool {
    header_with_close(ui, title, |ui| super::search_controls::close(ui).clicked())
}

fn header_with_close(ui: &mut Ui, title: &str, close: impl FnOnce(&mut Ui) -> bool) -> bool {
    let close = ui
        .allocate_ui_with_layout(
            egui::vec2(ui.available_width(), CONTROL_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(RichText::new(title).size(18.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), close)
                    .inner
            },
        )
        .inner;
    ui.separator();
    close
}

/// Place the primary action first so it sits at the trailing edge.
pub fn footer<T>(ui: &mut Ui, actions: impl FnOnce(&mut Ui) -> T) -> T {
    ui.add_space(4.0);
    ui.separator();
    trailing_row(ui, actions)
}

pub fn trailing_row<T>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> T) -> T {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), CONTROL_HEIGHT),
        Layout::right_to_left(Align::Center).with_main_wrap(true),
        contents,
    )
    .inner
}

/// Height available below the current controls after reserving space for following controls.
pub fn remaining_height(ui: &Ui, used_below: f32) -> f32 {
    ui.ctx().content_rect().height()
        - VIEWPORT_INSETS
        - (ui.next_widget_position().y - ui.max_rect().top())
        - used_below
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_header_keeps_the_body_within_view() {
        let ctx = Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            show(ctx, Id::new("compact header"), 500.0, |ui| {
                let top = ui.next_widget_position().y;
                header(ui, "Search Everywhere");
                let body = ui.label("Search scopes");
                assert!(body.rect.top() - top < 65.0);
                assert!(body.rect.is_finite());
            });
        });
    }
}
