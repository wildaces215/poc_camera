//! Visual identity: colours, fonts and widget styling.

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};

pub const BG: Color32 = Color32::from_rgb(0x0D, 0x0F, 0x14);
pub const PANEL: Color32 = Color32::from_rgb(0x13, 0x16, 0x1C);
pub const CARD: Color32 = Color32::from_rgb(0x1A, 0x1E, 0x27);
pub const CARD_HI: Color32 = Color32::from_rgb(0x23, 0x28, 0x34);
pub const BORDER: Color32 = Color32::from_rgb(0x2B, 0x31, 0x3E);
pub const TEXT: Color32 = Color32::from_rgb(0xE9, 0xEC, 0xF2);
pub const MUTED: Color32 = Color32::from_rgb(0x8B, 0x93, 0xA3);
pub const ACCENT: Color32 = Color32::from_rgb(0x5B, 0x8C, 0xFF);
pub const GREEN: Color32 = Color32::from_rgb(0x36, 0xC7, 0x6C);
pub const RED: Color32 = Color32::from_rgb(0xFF, 0x5C, 0x63);
pub const AMBER: Color32 = Color32::from_rgb(0xF2, 0xA8, 0x33);

/// Rounded-corner presets, in points.
pub const R_CARD: u8 = 14;
pub const R_CTRL: u8 = 9;

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    install_style(ctx);
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // Use the real macOS system UI font when it is available. SFNS.ttf is a
    // variable font; ab_glyph renders its default (Regular) instance.
    let candidates = [
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
    ];
    for path in candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        fonts
            .font_data
            .insert("ui".to_owned(), std::sync::Arc::new(FontData::from_owned(bytes)));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "ui".to_owned());
        }
        if let Some(list) = fonts.families.get_mut(&FontFamily::Monospace) {
            list.push("ui".to_owned());
        }
        break;
    }

    ctx.set_fonts(fonts);
}

fn install_style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.faint_bg_color = Color32::from_rgb(0x17, 0x1B, 0x23);
    v.extreme_bg_color = Color32::from_rgb(0x0A, 0x0C, 0x10);
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.hyperlink_color = ACCENT;
    v.override_text_color = Some(TEXT);

    let radius = CornerRadius::same(R_CTRL);

    v.widgets.noninteractive.bg_fill = CARD;
    v.widgets.noninteractive.weak_bg_fill = CARD;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.noninteractive.corner_radius = radius;

    v.widgets.inactive.bg_fill = CARD_HI;
    v.widgets.inactive.weak_bg_fill = CARD_HI;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.corner_radius = radius;

    v.widgets.hovered.bg_fill = Color32::from_rgb(0x2C, 0x33, 0x42);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2C, 0x33, 0x42);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.8));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.hovered.corner_radius = radius;

    v.widgets.active.bg_fill = ACCENT.gamma_multiply(0.85);
    v.widgets.active.weak_bg_fill = ACCENT.gamma_multiply(0.85);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.active.corner_radius = radius;

    v.widgets.open.bg_fill = CARD_HI;
    v.widgets.open.weak_bg_fill = CARD_HI;
    v.widgets.open.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.open.corner_radius = radius;

    use FontFamily::{Monospace as M, Proportional as P};
    let text_styles: std::collections::BTreeMap<TextStyle, FontId> = [
        (TextStyle::Heading, FontId::new(21.0, P)),
        (TextStyle::Body, FontId::new(13.5, P)),
        (TextStyle::Button, FontId::new(13.5, P)),
        (TextStyle::Small, FontId::new(11.0, P)),
        (TextStyle::Monospace, FontId::new(12.5, M)),
    ]
    .into();

    // Apply to every theme so the app stays coherent if macOS flips appearance.
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(move |style| {
        style.visuals = v.clone();
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size.y = 26.0;
        style.spacing.slider_width = 140.0;
        style.spacing.menu_margin = egui::Margin::same(8);
        style.text_styles = text_styles.clone();
    });
}
