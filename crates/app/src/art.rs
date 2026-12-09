//! Game art: pictures the user drops into `<data folder>/art/`, with a
//! generated tile for games that have none. Nothing is bundled or fetched.

use std::collections::HashMap;
use std::path::PathBuf;

use eframe::egui::{self, Color32, FontId, Mesh, Pos2, Rect, Shape, Stroke, TextureHandle, Vec2};

use crate::theme;

#[derive(Default)]
pub struct ArtCache {
    textures: HashMap<String, Option<TextureHandle>>,
    blurs: HashMap<String, Option<TextureHandle>>,
}

impl ArtCache {
    /// The folder the user fills with `<game id>.png` (or .jpg / .webp).
    pub fn folder() -> Option<PathBuf> {
        revlink_core::config::Config::data_dir().map(|d| d.join("art"))
    }

    /// Where a picture named `name` is looked for: the data folder first, then
    /// an `art` folder next to the program (so a download can ship its own).
    fn folders() -> Vec<PathBuf> {
        let beside = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|d| d.join("art")));
        Self::folder().into_iter().chain(beside).collect()
    }

    /// The first existing file `<name>.<png|jpg|jpeg|webp>` in [`Self::folders`].
    fn find(name: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for folder in Self::folders() {
            for ext in ["png", "jpg", "jpeg", "webp"] {
                let path = folder.join(format!("{name}.{ext}"));
                if path.is_file() {
                    found.push(path);
                }
            }
        }
        found
    }

    /// The picture of a game, loaded on first use. `None` when there is none.
    /// The cover (vertical picture) of a game: `<id>-cover.*`, or the
    /// background picture when there is no cover.
    pub fn cover(&mut self, ctx: &egui::Context, id: &str) -> Option<TextureHandle> {
        self.get(ctx, &format!("{id}-cover")).or_else(|| self.get(ctx, id))
    }

    /// The background picture of a game: `<id>.*`, or its cover when there
    /// is no background.
    pub fn background(&mut self, ctx: &egui::Context, id: &str) -> Option<TextureHandle> {
        self.get(ctx, id).or_else(|| self.get(ctx, &format!("{id}-cover")))
    }

    /// The picture of a save card: `card-<number>.*`. `None` means the
    /// default (pink Aime) face is drawn.
    pub fn card_image(&mut self, ctx: &egui::Context, number: &str) -> Option<TextureHandle> {
        self.get(ctx, &format!("card-{number}"))
    }

    /// Forgets the loaded picture of a card, after it changed on disk.
    pub fn forget_card(&mut self, number: &str) {
        self.textures.remove(&format!("card-{number}"));
    }

    /// Makes `source` (any png/jpg/webp) the picture of card `number`:
    /// cropped to card proportions, corners rounded, saved in the art folder.
    pub fn set_card_image(&mut self, source: &std::path::Path, number: &str) -> Result<(), String> {
        let folder = Self::folder().ok_or("no data folder")?;
        let bytes = std::fs::read(source).map_err(|e| format!("cannot read {}: {e}", source.display()))?;
        let image = image::load_from_memory(&bytes).map_err(|_| "that file is not a picture (png, jpg or webp)".to_owned())?;
        let (w, h) = (1024u32, 646u32); // card proportions, 1.586
        let mut card = image.resize_to_fill(w, h, image::imageops::FilterType::Lanczos3).to_rgba8();
        let radius = h as f32 * 0.065;
        for (x, y, px) in card.enumerate_pixels_mut() {
            let dx = (radius - x as f32 - 0.5).max(x as f32 + 0.5 - (w as f32 - radius)).max(0.0);
            let dy = (radius - y as f32 - 0.5).max(y as f32 + 0.5 - (h as f32 - radius)).max(0.0);
            let outside = (dx * dx + dy * dy).sqrt() - radius;
            let coverage = (0.5 - outside).clamp(0.0, 1.0);
            px.0[3] = (px.0[3] as f32 * coverage) as u8;
        }
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        self.clear_card_image(number);
        card.save(folder.join(format!("card-{number}.png"))).map_err(|e| e.to_string())?;
        self.forget_card(number);
        Ok(())
    }

    /// Back to the default picture for card `number`.
    pub fn clear_card_image(&mut self, number: &str) {
        if let Some(folder) = Self::folder() {
            for ext in ["png", "jpg", "jpeg", "webp"] {
                let _ = std::fs::remove_file(folder.join(format!("card-{number}.{ext}")));
            }
        }
        self.forget_card(number);
    }

    /// Whether card `number` has its own picture.
    pub fn has_card_image(number: &str) -> bool {
        Self::folder().is_some_and(|f| ["png", "jpg", "jpeg", "webp"].iter().any(|e| f.join(format!("card-{number}.{e}")).exists()))
    }

    /// A blurred, small copy of the background picture, for the sub-menus.
    pub fn blurred(&mut self, ctx: &egui::Context, id: &str) -> Option<TextureHandle> {
        if let Some(done) = self.blurs.get(id) {
            return done.clone();
        }
        let made = Self::read(id).or_else(|| Self::read(&format!("{id}-cover"))).map(|image| {
            let small = image.resize(480, 480, image::imageops::FilterType::Triangle).to_rgba8();
            let blurred = image::imageops::blur(&small, 6.0);
            let size = [blurred.width() as usize, blurred.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(size, blurred.as_raw());
            ctx.load_texture(format!("art-{id}-blur"), color, egui::TextureOptions::LINEAR)
        });
        self.blurs.insert(id.to_owned(), made.clone());
        made
    }

    /// The decoded picture file `<name>.*` of the art folder.
    fn read(name: &str) -> Option<image::DynamicImage> {
        for path in Self::find(name) {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            match image::load_from_memory(&bytes) {
                Ok(image) => return Some(image),
                Err(_) => tracing::warn!("{} is not a readable image", path.display()),
            }
        }
        None
    }

    /// A picture file by name, loaded on first use. `None` when there is none.
    fn get(&mut self, ctx: &egui::Context, id: &str) -> Option<TextureHandle> {
        self.textures
            .entry(id.to_owned())
            .or_insert_with(|| {
                for path in Self::find(id) {
                    let Ok(bytes) = std::fs::read(&path) else { continue };
                    let Ok(image) = image::load_from_memory(&bytes) else {
                        tracing::warn!("{} is not a readable image", path.display());
                        continue;
                    };
                    // Large pictures are shrunk: the screen never shows more.
                    let image = if image.width() > 2048 { image.resize(2048, 2048, image::imageops::FilterType::Triangle) } else { image };
                    let rgba = image.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                    return Some(ctx.load_texture(format!("art-{id}"), color, egui::TextureOptions::LINEAR));
                }
                None
            })
            .clone()
    }
}

/// Draws `texture` filling `rect` (cropped, not stretched).
pub fn paint_cover(painter: &egui::Painter, rect: Rect, texture: &TextureHandle, tint: Color32) {
    let size = texture.size_vec2();
    let scale = (rect.width() / size.x).max(rect.height() / size.y);
    let shown = Vec2::new(rect.width() / scale / size.x, rect.height() / scale / size.y);
    let uv = Rect::from_center_size(Pos2::new(0.5, 0.5), shown);
    painter.image(texture.id(), rect, uv, tint);
}

/// A vertical two-colour gradient.
pub fn paint_gradient(painter: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// The tile of a game without a picture: gradient, angled stripes, the
/// initials very large and the name below.
pub fn paint_generated(painter: &egui::Painter, rect: Rect, id: &str, name: &str, subtitle: &str, time: f64) {
    let hue = theme::hue_of(id);
    let dark = Color32::from_rgb(hue.r() / 8, hue.g() / 8, hue.b() / 8);
    let mid = Color32::from_rgb(hue.r() / 3, hue.g() / 3, hue.b() / 3);
    let painter = painter.with_clip_rect(rect);
    paint_gradient(&painter, rect, mid, dark);
    let _ = time;
    let initials: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    painter.text(
        rect.center() - Vec2::new(0.0, rect.height() * 0.1),
        egui::Align2::CENTER_CENTER,
        initials,
        FontId::proportional(rect.height() * 0.3),
        theme::with_alpha(hue, 230),
    );
    let line_y = rect.bottom() - rect.height() * 0.30;
    painter.line_segment([Pos2::new(rect.left() + 16.0, line_y), Pos2::new(rect.right() - 16.0, line_y)], Stroke::new(1.5, theme::with_alpha(hue, 160)));
    let galley = painter.layout(name.to_owned(), FontId::proportional(rect.height() * 0.07), theme::TEXT, rect.width() - 32.0);
    painter.galley(Pos2::new(rect.left() + 16.0, line_y + 10.0), galley, theme::TEXT);
    painter.text(
        Pos2::new(rect.left() + 16.0, rect.bottom() - 14.0),
        egui::Align2::LEFT_BOTTOM,
        subtitle,
        FontId::proportional(rect.height() * 0.05),
        theme::DIM,
    );
}
