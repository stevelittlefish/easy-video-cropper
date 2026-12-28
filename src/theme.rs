use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

pub const BACKGROUND: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x22);
/// Behind the video and the filmstrip.
pub const WELL: Color32 = Color32::from_rgb(0x0e, 0x0f, 0x12);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xe9, 0xed);
pub const MUTED: Color32 = Color32::from_rgb(0x9b, 0xa0, 0xab);
pub const FAINT: Color32 = Color32::from_rgb(0x6a, 0x6f, 0x7b);
pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0xc2, 0x33);
pub const ACCENT_HOT: Color32 = Color32::from_rgb(0xff, 0xd6, 0x73);
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x2a, 0x1e, 0x00);
pub const ERROR: Color32 = Color32::from_rgb(0xff, 0x8a, 0x7a);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        for (text_style, size) in [
            (TextStyle::Body, 14.5),
            (TextStyle::Button, 14.5),
            (TextStyle::Small, 12.5),
            (TextStyle::Heading, 22.0),
        ] {
            let font = FontId::new(size, FontFamily::Proportional);
            style.text_styles.insert(text_style, font);
        }
        let mono = FontId::new(14.5, FontFamily::Monospace);
        style.text_styles.insert(TextStyle::Monospace, mono);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.interact_size.y = 32.0;

        let v = &mut style.visuals;
        v.panel_fill = BACKGROUND;
        v.window_fill = BACKGROUND;
        v.extreme_bg_color = WELL;
        v.selection.bg_fill = Color32::from_rgb(0x6b, 0x50, 0x10);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        let w = &mut v.widgets;
        let fills = [
            (&mut w.inactive, 0x2d, 0x30, 0x38),
            (&mut w.hovered, 0x3a, 0x3e, 0x48),
            (&mut w.active, 0x46, 0x4b, 0x57),
        ];
        for (state, r, g, b) in fills {
            state.weak_bg_fill = Color32::from_rgb(r, g, b);
            state.bg_fill = state.weak_bg_fill;
            state.fg_stroke = Stroke::new(1.0, TEXT);
            state.bg_stroke = Stroke::NONE;
            state.corner_radius = CornerRadius::same(6);
            state.expansion = 0.0;
        }
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    });
}
