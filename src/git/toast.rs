use crate::{
    icons::{self, Icon},
    theme,
};
use eframe::egui;
use std::{collections::VecDeque, time::Duration};

const MAX_TOASTS: usize = 3;
const MAX_PREVIEW_CHARS: usize = 2_500;
const LIFETIME: Duration = Duration::from_secs(12);

fn id(ctx: &egui::Context) -> egui::Id {
    egui::Id::new(("git-errors", ctx.viewport_id()))
}

pub(super) fn report(ctx: &egui::Context, message: impl Into<String>) {
    let id = id(ctx);
    ctx.data_mut(|data| {
        let messages = data.get_temp_mut_or_default::<VecDeque<String>>(id);
        messages.push_back(message.into());
        if messages.len() > MAX_TOASTS {
            messages.pop_front();
        }
    });
    ctx.request_repaint();
}

#[derive(Default)]
pub(super) struct Toasts {
    active: VecDeque<Toast>,
    next_id: u64,
}

struct Toast {
    id: u64,
    message: String,
    preview_end: usize,
    until: f64,
}

impl Toasts {
    pub fn show(&mut self, ctx: &egui::Context, bottom_inset: f32) {
        let now = ctx.input(|input| input.time);
        let id = id(ctx);
        if let Some(messages) = ctx.data_mut(|data| data.remove_temp::<VecDeque<String>>(id)) {
            for message in messages {
                self.active.retain(|toast| toast.message != message);
                let preview_end = message
                    .char_indices()
                    .nth(MAX_PREVIEW_CHARS)
                    .map_or(message.len(), |(end, _)| end);
                self.active.push_back(Toast {
                    id: self.next_id,
                    message,
                    preview_end,
                    until: now + LIFETIME.as_secs_f64(),
                });
                self.next_id += 1;
                if self.active.len() > MAX_TOASTS {
                    self.active.pop_front();
                }
            }
        }
        self.active.retain(|toast| toast.until > now);
        if self.active.is_empty() {
            return;
        }
        let max_width = (ctx.content_rect().width() - 48.0).clamp(0.0, 360.0);
        let max_message_height = (ctx.content_rect().height() * 0.14).clamp(32.0, 96.0);
        egui::Area::new(id)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(12.0, -bottom_inset))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = theme::CONTROL_GAP;
                self.active.retain(|toast| {
                    ctx.request_repaint_after(Duration::from_secs_f64(toast.until - now));
                    ui.push_id(toast.id, |ui| toast.show(ui, max_width, max_message_height))
                        .inner
                });
            });
    }
}

impl Toast {
    fn show(&self, ui: &mut egui::Ui, width: f32, max_message_height: f32) -> bool {
        egui::Frame::window(ui.style())
            .inner_margin(10)
            .show(ui, |ui| {
                ui.set_width(width);
                let mut dismiss = false;
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Git error")
                            .strong()
                            .color(ui.visuals().error_fg_color),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        dismiss =
                            icons::toolbar(ui, true, Icon::Close, "Dismiss Git error").clicked();
                        if icons::toolbar(ui, true, Icon::Copy, "Copy Git error").clicked() {
                            ui.ctx().copy_text(self.message.clone());
                        }
                    });
                });
                egui::ScrollArea::vertical()
                    .max_height(max_message_height)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(&self.message[..self.preview_end]).wrap());
                        if self.preview_end < self.message.len() {
                            ui.weak("Copy the Git error for the full output.");
                        }
                    });
                !dismiss
            })
            .inner
    }
}
