use crate::{
    icons,
    theme::{COMPACT_CONTROL_HEIGHT, CONTROL_GAP},
};
use eframe::egui::{self, Color32, RichText, Stroke, pos2, vec2};
use std::hash::Hash;

pub const ROW_HEIGHT: f32 = COMPACT_CONTROL_HEIGHT;
pub const DETAIL_ROW_HEIGHT: f32 = 40.0;

#[derive(Clone, Copy)]
pub enum RowDetail<'a> {
    Subtitle(&'a str),
    Trailing(&'a str),
}

pub enum RowMarker<'a> {
    Status {
        glyph: &'a str,
        label: &'a str,
        color: Color32,
    },
    Disclosure {
        expanded: bool,
    },
}

pub fn preview_frame(ctx: &egui::Context) -> egui::Frame {
    let colors = crate::theme::colors(ctx);
    egui::Frame::new()
        .fill(colors.inset)
        .stroke(Stroke::new(1.0_f32, colors.line))
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(8, 6))
}

pub fn list_row(
    ui: &mut egui::Ui,
    id: impl Hash,
    height: f32,
    selected: bool,
    keyboard_focus: bool,
    accessible_label: impl Fn() -> String,
) -> egui::Response {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let response = ui
        .interact(rect, ui.make_persistent_id(id), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            response.enabled(),
            selected,
            accessible_label(),
        )
    });

    let painter = ui.painter_at(rect);
    let focused = response.has_focus() || keyboard_focus;
    let row = rect.shrink2(vec2(0.0, 1.0));
    if selected {
        painter.rect_filled(row, 4, ui.visuals().selection.bg_fill);
        painter.rect_filled(
            egui::Rect::from_min_size(
                row.left_top() + vec2(0.0, 4.0),
                vec2(2.0, row.height() - 8.0),
            ),
            1,
            ui.visuals().hyperlink_color,
        );
    } else if focused || response.hovered() {
        painter.rect_filled(row, 4, ui.visuals().widgets.hovered.bg_fill);
    }
    if focused {
        painter.rect_stroke(
            row,
            4,
            Stroke::new(1.0_f32, ui.visuals().hyperlink_color),
            egui::StrokeKind::Inside,
        );
    }
    response
}

pub fn labeled_row(
    ui: &mut egui::Ui,
    id: impl Hash,
    label: &str,
    selected: bool,
    marker: Option<RowMarker<'_>>,
    detail: Option<RowDetail<'_>>,
) -> egui::Response {
    let height = if matches!(detail, Some(RowDetail::Subtitle(_))) {
        DETAIL_ROW_HEIGHT
    } else {
        ROW_HEIGHT
    };
    let response = list_row(ui, id, height, selected, false, || {
        let detail = detail.as_ref().map(|detail| match detail {
            RowDetail::Subtitle(text) | RowDetail::Trailing(text) => *text,
        });
        let marker_label = match marker {
            Some(RowMarker::Status { label, .. }) => Some(label),
            Some(RowMarker::Disclosure { expanded: true }) => Some("Expanded"),
            Some(RowMarker::Disclosure { expanded: false }) => Some("Collapsed"),
            None => None,
        };
        [marker_label, Some(label), detail]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    });
    let rect = response.rect;
    let mut left = rect.left() + CONTROL_GAP;
    let mut right = rect.right() - CONTROL_GAP;
    let centered = rect.center().y;
    let mut primary_y = centered;
    if let Some(marker) = marker {
        match marker {
            RowMarker::Status { glyph, color, .. } => {
                row_text(
                    ui,
                    rect,
                    left..=(left + 18.0).min(right),
                    centered,
                    RichText::new(glyph).strong().color(color),
                    egui::Align::Min,
                );
            }
            RowMarker::Disclosure { expanded } => icons::paint_disclosure(
                &ui.painter_at(rect),
                pos2(left + 5.0, centered),
                expanded,
                ui.visuals().weak_text_color(),
            ),
        }
        left += 22.0;
    }
    match detail {
        Some(RowDetail::Subtitle(subtitle)) => {
            primary_y = rect.top() + 12.0;
            row_text(
                ui,
                rect,
                left..=right,
                rect.bottom() - 11.0,
                RichText::new(subtitle)
                    .small()
                    .color(ui.visuals().weak_text_color()),
                egui::Align::Min,
            );
        }
        Some(RowDetail::Trailing(value)) if !value.is_empty() => {
            let text = RichText::new(value)
                .small()
                .color(ui.visuals().weak_text_color());
            let limit = (rect.width() * 0.44).min((right - left).max(0.0));
            let width = row_text(
                ui,
                rect,
                right - limit..=right,
                centered,
                text,
                egui::Align::Max,
            );
            right -= width + 10.0;
        }
        _ => (),
    }
    row_text(
        ui,
        rect,
        left..=right,
        primary_y,
        RichText::new(label).color(ui.visuals().text_color()),
        egui::Align::Min,
    );
    response
}

pub fn row_text(
    ui: &egui::Ui,
    rect: egui::Rect,
    range: std::ops::RangeInclusive<f32>,
    y: f32,
    text: RichText,
    align: egui::Align,
) -> f32 {
    let width = range.end() - range.start();
    if width <= 0.0 {
        return 0.0;
    }
    let text = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        width,
        egui::TextStyle::Body,
    );
    let size = text.size();
    let x = align.align_size_within_range(size.x, range).min;
    ui.painter_at(rect)
        .galley(pos2(x, y - size.y / 2.0), text, ui.visuals().text_color());
    size.x.min(width)
}

pub fn split(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui, &mut egui::Ui)) {
    let width = ui.available_width();
    split_at(
        ui,
        (width * 0.33).clamp(170.0, 330.0).min(width * 0.44),
        content,
    );
}

pub fn split_at(
    ui: &mut egui::Ui,
    list_width: f32,
    content: impl FnOnce(&mut egui::Ui, &mut egui::Ui),
) {
    let (_, rect) = ui.allocate_space(ui.available_size().max(egui::Vec2::ZERO));
    let width = rect.width();
    let gap = 8.0_f32.min(width * 0.06);
    let x = rect.left() + list_width + gap;
    ui.painter().vline(
        x,
        rect.y_range(),
        Stroke::new(1.0_f32, ui.visuals().window_stroke.color),
    );
    let layout = egui::Layout::top_down(egui::Align::Min);
    let list_rect = egui::Rect::from_min_max(rect.min, pos2(x - gap, rect.bottom()));
    let detail_rect = egui::Rect::from_min_max(pos2(x + gap, rect.top()), rect.max);
    let mut list = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("list")
            .max_rect(list_rect)
            .layout(layout),
    );
    let mut detail = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("detail")
            .max_rect(detail_rect)
            .layout(layout),
    );
    list.set_clip_rect(ui.clip_rect().intersect(list_rect));
    detail.set_clip_rect(ui.clip_rect().intersect(detail_rect));
    content(&mut list, &mut detail);
}
