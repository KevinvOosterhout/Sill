use crate::icons::{self, Icon};
use eframe::egui;

pub(crate) fn close(ui: &mut egui::Ui) -> egui::Response {
    icons::toolbar(ui, true, Icon::Close, "Close search (Esc)")
}

pub(crate) fn field(
    ui: &mut egui::Ui,
    id: egui::Id,
    text: &mut String,
    label: &str,
    icon: Icon,
    limit: usize,
) -> egui::Response {
    let colors = super::colors(ui.ctx());
    let focused = ui.memory(|memory| memory.has_focus(id));
    let border = if focused { colors.accent } else { colors.line };
    egui::Frame::new()
        .fill(colors.inset)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(8, 0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(16.0, 24.0), egui::Sense::hover());
                icons::paint(ui.painter(), icon, rect.center(), colors.muted);
                let response = ui.add(
                    super::text_field(text)
                        .id(id)
                        .hint_text(label)
                        .frame(false)
                        .min_size(egui::vec2(0.0, 24.0))
                        .margin(egui::Margin::symmetric(0, 2))
                        .desired_width(ui.available_width())
                        .char_limit(limit),
                );
                ui.ctx()
                    .accesskit_node_builder(response.id, |node| node.set_label(label));
                response
            })
            .inner
        })
        .inner
}

pub(crate) const OPTION_WIDTH: f32 = 25.0;

pub(crate) fn option(ui: &mut egui::Ui, value: &mut bool, glyph: &str, label: &str) -> bool {
    let response = ui.add_sized(
        [OPTION_WIDTH, 24.0],
        egui::Button::selectable(*value, egui::RichText::new(glyph).monospace()),
    );
    let changed = response.clicked();
    if changed {
        *value = !*value;
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            response.enabled(),
            *value,
            label,
        )
    });
    response.on_hover_text(label);
    changed
}
