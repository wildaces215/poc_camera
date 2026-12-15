//! Small hand-rolled widgets so the app has its own look instead of stock egui.

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Margin, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::theme;

/// Rounded status pill: a coloured dot plus a short label.
pub fn pill(ui: &mut Ui, text: &str, dot: Color32) {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, theme::TEXT);
    let pad = vec2(9.0, 4.5);
    let size = vec2(galley.size().x + pad.x * 2.0 + 12.0, galley.size().y + pad.y * 2.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());

    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(255), theme::CARD_HI);
    painter.rect_stroke(
        rect,
        CornerRadius::same(255),
        Stroke::new(1.0, theme::BORDER),
        StrokeKind::Inside,
    );
    let dot_c = pos2(rect.left() + pad.x + 3.0, rect.center().y);
    painter.circle_filled(dot_c, 3.5, dot);
    painter.galley(
        pos2(dot_c.x + 7.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::TEXT,
    );
}

/// Titled card container.
pub fn card(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::R_CARD))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title.to_uppercase())
                    .size(10.0)
                    .color(theme::MUTED)
                    .extra_letter_spacing(0.9),
            );
            ui.add_space(8.0);
            add(ui);
        });
    ui.add_space(2.0);
}

pub fn field_label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(theme::MUTED));
}

/// Segmented control. Returns the newly clicked index, if any.
pub fn segmented(ui: &mut Ui, labels: &[&str], selected: usize) -> Option<usize> {
    let width = ui.available_width();
    let height = 32.0;
    let gap = 3.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(9), theme::BG);

    let n = labels.len() as f32;
    let seg_w = (rect.width() - gap * (n + 1.0)) / n.max(1.0);
    let mut clicked = None;

    for (i, label) in labels.iter().enumerate() {
        let x = rect.left() + gap + i as f32 * (seg_w + gap);
        let r = Rect::from_min_size(
            pos2(x, rect.top() + gap),
            vec2(seg_w, rect.height() - gap * 2.0),
        );
        let response = ui.interact(r, ui.scope_id().with(("seg", i)), Sense::click());
        let active = i == selected;
        let hovered = response.hovered();

        if active {
            painter.rect_filled(r, CornerRadius::same(7), theme::ACCENT);
        } else if hovered {
            painter.rect_filled(r, CornerRadius::same(7), theme::CARD_HI);
        }

        painter.text(
            r.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(12.5),
            if active { Color32::WHITE } else { theme::TEXT },
        );

        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if response.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// Primary record / stop button.
pub fn record_button(ui: &mut Ui, recording: bool, enabled: bool) -> Response {
    let size = vec2(ui.available_width(), 46.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter().clone();

    let (fill, label) = if recording {
        (theme::CARD_HI, "Stop recording")
    } else if enabled {
        (theme::RED, "Start recording")
    } else {
        (theme::CARD, "Waiting for a frame…")
    };

    let fill = if enabled || recording {
        if response.hovered() {
            fill.gamma_multiply(1.18)
        } else {
            fill
        }
    } else {
        fill
    };

    painter.rect_filled(rect, CornerRadius::same(11), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(
            1.0,
            if recording {
                theme::RED.gamma_multiply(0.7)
            } else {
                Color32::from_black_alpha(40)
            },
        ),
        StrokeKind::Inside,
    );

    let text_color = if !enabled && !recording {
        theme::MUTED
    } else {
        Color32::WHITE
    };

    // Icon: filled circle for record, rounded square for stop.
    let icon_c = pos2(rect.left() + 24.0, rect.center().y);
    if recording {
        painter.rect_filled(
            Rect::from_center_size(icon_c, vec2(10.0, 10.0)),
            CornerRadius::same(2),
            theme::RED,
        );
    } else {
        painter.circle_filled(icon_c, 6.0, text_color);
    }

    painter.text(
        pos2(icon_c.x + 16.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        text_color,
    );

    if enabled || recording {
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    } else {
        ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
    }

    response
}

/// Key/value line used in the footer.
pub fn meta(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.label(RichText::new(key).size(11.0).color(theme::MUTED));
        ui.label(RichText::new(value).size(11.5).color(theme::TEXT));
    });
}

/// Small text-only link-style button.
pub fn link_button(ui: &mut Ui, text: &str) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(11.5), theme::ACCENT);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::click());
    let color = if response.hovered() {
        theme::ACCENT.gamma_multiply(1.25)
    } else {
        theme::ACCENT
    };
    ui.painter().galley(rect.min, galley, color);
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter().line_segment(
            [
                pos2(rect.left(), rect.bottom()),
                pos2(rect.right(), rect.bottom()),
            ],
            Stroke::new(1.0, color),
        );
    }
    response
}
