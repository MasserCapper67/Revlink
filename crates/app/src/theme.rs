//! The dark neon arcade look: colours, widget style and a few drawing helpers.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Shape, Stroke, Vec2};

pub const BG: Color32 = Color32::from_rgb(14, 17, 24);
pub const PANEL: Color32 = Color32::from_rgb(24, 29, 40);
pub const CYAN: Color32 = Color32::from_rgb(74, 144, 226);
pub const GOLD: Color32 = Color32::from_rgb(214, 170, 70);
pub const TEXT: Color32 = Color32::from_rgb(226, 230, 240);
pub const DIM: Color32 = Color32::from_rgb(138, 146, 166);

/// Sets the dark neon style for every widget of the app.
pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(30, 36, 52);
    v.faint_bg_color = Color32::from_rgb(28, 33, 46);
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(74, 144, 226, 90);
    v.selection.stroke = Stroke::new(1.0, CYAN);
    v.hyperlink_color = CYAN;
    let round = 6.0;
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.corner_radius = egui::CornerRadius::same(round as u8);
    }
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 36));
    v.widgets.inactive.bg_fill = Color32::from_rgb(34, 40, 56);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(34, 40, 56);
    v.widgets.hovered.bg_fill = Color32::from_rgb(46, 56, 80);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(46, 56, 80);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, CYAN);
    v.widgets.active.bg_stroke = Stroke::new(1.5, CYAN);
    ctx.set_visuals(v);
    ctx.all_styles_mut(|style| {
        use egui::{FontFamily::{Monospace, Proportional}, TextStyle};
        style.text_styles.insert(TextStyle::Body, FontId::new(16.0, Proportional));
        style.text_styles.insert(TextStyle::Button, FontId::new(16.0, Proportional));
        style.text_styles.insert(TextStyle::Heading, FontId::new(26.0, Proportional));
        style.text_styles.insert(TextStyle::Monospace, FontId::new(15.0, Monospace));
        style.text_styles.insert(TextStyle::Small, FontId::new(13.0, Proportional));
        style.spacing.item_spacing = Vec2::new(10.0, 10.0);
        style.spacing.button_padding = Vec2::new(14.0, 8.0);
        style.spacing.interact_size.y = 34.0;
    });
}

/// A colour for a game, steady across runs, taken from its id.
pub fn hue_of(id: &str) -> Color32 {
    let mut h: u32 = 2166136261;
    for b in id.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    hsv((h % 360) as f32, 0.45, 0.78)
}

pub fn hsv(h: f32, s: f32, v: f32) -> Color32 {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Color32::from_rgb(((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8)
}

pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// A rectangle with two opposite corners cut at an angle, the shape of the
/// panels and buttons.
pub fn angled(rect: Rect, cut: f32) -> Vec<Pos2> {
    vec![
        rect.left_top() + Vec2::new(cut, 0.0),
        rect.right_top(),
        rect.right_bottom() - Vec2::new(cut, 0.0),
        rect.left_bottom(),
    ]
}

/// A soft glow around an angled shape.
pub fn glow(painter: &egui::Painter, rect: Rect, cut: f32, color: Color32, strength: f32) {
    for i in 1..=6 {
        let grow = i as f32 * 2.5;
        let alpha = (60.0 * strength / i as f32) as u8;
        painter.add(Shape::closed_line(
            angled(rect.expand(grow), cut + grow * 0.3),
            Stroke::new(2.5, with_alpha(color, alpha)),
        ));
    }
}

/// A flat, sober button of the game menu. `focused` marks the keyboard or
/// pad selection.
pub fn flat_button(ui: &mut egui::Ui, label: &str, size: Vec2, enabled: bool, focused: bool) -> egui::Response {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hot = enabled && (focused || response.hovered());
    let lit = ui.ctx().animate_bool_with_time(response.id, hot, 0.12);
    let painter = ui.painter();
    let fill = Color32::from_rgba_unmultiplied(
        (28.0 + 46.0 * lit) as u8,
        (34.0 + 110.0 * lit) as u8,
        (46.0 + 180.0 * lit) as u8,
        (190.0 + 60.0 * lit) as u8,
    );
    painter.rect_filled(rect, 4.0, fill);
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0, with_alpha(Color32::WHITE, (30.0 + 60.0 * lit) as u8)), egui::StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(16.0),
        if enabled { TEXT } else { with_alpha(DIM, 150) },
    );
    response
}
