//! The Library screen in big-picture style: a carousel of the games with
//! their art, the selected game's title, and a row of large buttons.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Stroke, Vec2};
use revlink_core::library::InstalledGame;

use crate::art::{self, ArtCache};
use crate::{theme, App, Tab};

/// What the player asks for with keyboard, pad or wheel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
    Accept,
    Back,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Zone {
    #[default]
    Games,
    Buttons,
    /// The card carousel, and the actions of the focused card.
    Cards,
    CardActions,
    /// The online layer: the wheel of ways to play, and its fields and buttons.
    Online,
    OnlineAction,
}

/// What covers the main screen.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    #[default]
    None,
    Cards,
    Online,
}

#[derive(Default)]
pub struct BigPicture {
    pub selected: usize,
    pub zone: Zone,
    pub button: usize,
    pub art: ArtCache,
    /// What is open over the menu, and what was last drawn (for the closing fade).
    pub layer: Layer,
    pub drawn: Layer,
    pub online_tile: usize,
    /// Why the last attempt to open or join a room failed.
    pub online_error: String,
    pub online_wheel: crate::motion::Spring,
    pub card: usize,
    pub card_action: usize,
    /// Background cross-fade: the game shown before, the one now, and when it changed.
    bg_prev: String,
    pub bg_now: String,
    bg_since: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Solo,
    Online,
    Cards,
    Input,
    Servers,
    Settings,
}

const BUTTONS: [Button; 6] = [Button::Solo, Button::Online, Button::Cards, Button::Input, Button::Servers, Button::Settings];

enum Action {
    Solo(InstalledGame),
    Online(InstalledGame),
    Stop,
    Open(Tab),
    Cards,
}

/// Keyboard navigation of the big-picture screens.
pub fn keyboard_nav(ctx: &egui::Context) -> Vec<Nav> {
    use egui::Key::*;
    let mut out = Vec::new();
    ctx.input(|i| {
        for (keys, nav) in [
            (&[ArrowLeft, A][..], Nav::Left),
            (&[ArrowRight, D][..], Nav::Right),
            (&[ArrowUp, W][..], Nav::Up),
            (&[ArrowDown, S][..], Nav::Down),
            (&[Enter, Space][..], Nav::Accept),
            (&[Escape, Backspace][..], Nav::Back),
        ] {
            if keys.iter().any(|k| i.key_pressed(*k)) {
                out.push(nav);
            }
        }
    });
    out
}

impl App {
    /// Indices into `installed` of the games the launcher can run.
    pub fn playable(&self) -> Vec<usize> {
        (0..self.installed.len()).collect()
    }

    pub fn library_tab(&mut self, ui: &mut egui::Ui, nav: &[Nav]) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let time = ctx.input(|i| i.time);
        let painter = ui.painter_at(rect);
        let playable = self.playable();

        // Move the selection first, so this frame already shows it.
        let count = playable.len();
        self.bp.selected = self.bp.selected.min(count.saturating_sub(1));
        let mut accept = false;
        // While the card carousel is open it takes the keys.
        // A running session keeps the online layer open.
        if self.session.is_some() && self.bp.layer == Layer::None {
            self.bp.layer = Layer::Online;
            self.bp.zone = Zone::OnlineAction;
        }
        let covered = self.bp.layer != Layer::None;
        if covered {
            self.bp.drawn = self.bp.layer;
        }
        let own_nav: &[Nav] = if covered { &[] } else { nav };
        for n in own_nav {
            match (n, self.bp.zone) {
                (Nav::Left, Zone::Games) => self.bp.selected = self.bp.selected.saturating_sub(1),
                (Nav::Right, Zone::Games) => self.bp.selected = (self.bp.selected + 1).min(count.saturating_sub(1)),
                (Nav::Left, Zone::Buttons) => self.bp.button = self.bp.button.saturating_sub(1),
                (Nav::Right, Zone::Buttons) => self.bp.button = (self.bp.button + 1).min(BUTTONS.len() - 1),
                (Nav::Down, Zone::Games) => self.bp.zone = Zone::Buttons,
                (Nav::Up, Zone::Buttons) => self.bp.zone = Zone::Games,
                (Nav::Accept, Zone::Games) => self.bp.zone = Zone::Buttons,
                (Nav::Accept, Zone::Buttons) => accept = true,
                _ => {}
            }
        }

        let selected_game = playable.get(self.bp.selected).map(|&i| self.installed[i].clone());
        // The card carousel opening: 0 closed, 1 open.
        let open_t = if self.screenshot.is_some() {
            f32::from(covered)
        } else {
            ctx.animate_bool_with_time_and_easing(ui.make_persistent_id("cards-open"), covered, 0.42, egui::emath::easing::linear)
        };
        let selected_id = selected_game.as_ref().map(|g| g.id.clone()).unwrap_or_default();

        // Background: the selected game's picture, fading from the previous one.
        if selected_id != self.bp.bg_now {
            self.bp.bg_prev = std::mem::replace(&mut self.bp.bg_now, selected_id.clone());
            self.bp.bg_since = time;
        }
        // The first picture appears at once; later ones fade in over the last.
        let fade = if self.bp.bg_prev.is_empty() { 1.0 } else { (((time - self.bp.bg_since) / 0.4) as f32).clamp(0.0, 1.0) };
        painter.rect_filled(rect, 0.0, theme::BG);
        art::paint_gradient(&painter, rect, Color32::from_rgb(28, 34, 48), theme::BG);
        for (id, alpha) in [(self.bp.bg_prev.clone(), 1.0 - fade), (self.bp.bg_now.clone(), fade)] {
            if id.is_empty() || alpha <= 0.0 {
                continue;
            }
            if let Some(texture) = self.bp.art.background(&ctx, &id) {
                let shade = (80.0 * alpha) as u8;
                art::paint_cover(&painter, rect, &texture, Color32::from_rgba_unmultiplied(shade, shade, shade, (255.0 * alpha) as u8));
            }
        }
        art::paint_gradient(&painter, Rect::from_min_max(rect.left_top(), Pos2::new(rect.right(), rect.top() + 120.0)), Color32::from_black_alpha(170), Color32::TRANSPARENT);
        art::paint_gradient(&painter, Rect::from_min_max(Pos2::new(rect.left(), rect.top() + rect.height() * 0.42), rect.right_bottom()), Color32::TRANSPARENT, Color32::from_black_alpha(235));

        // With the cards open, the picture goes soft and dark behind them.
        if open_t > 0.0
            && let Some(soft) = self.bp.art.blurred(&ctx, &self.bp.bg_now.clone())
        {
            let shade = (80.0 * open_t) as u8;
            art::paint_cover(&painter, rect, &soft, Color32::from_rgba_unmultiplied(shade, shade, shade, (255.0 * open_t) as u8));
        }
        // Top bar.
        painter.rect_filled(Rect::from_min_size(rect.left_top(), Vec2::new(rect.width(), 44.0)), 0.0, Color32::from_black_alpha(120));
        painter.text(rect.left_top() + Vec2::new(24.0, 22.0), egui::Align2::LEFT_CENTER, "REVLINK", FontId::proportional(18.0), theme::TEXT);
        painter.text(rect.right_top() + Vec2::new(-24.0, 22.0), egui::Align2::RIGHT_CENTER, format!("{} game(s)", count), FontId::proportional(14.0), theme::DIM);

        if count == 0 {
            let message = "No games found. Open Settings and add the folder that holds your game folders.";
            painter.text(rect.center() - Vec2::new(0.0, 40.0), egui::Align2::CENTER_CENTER, message, FontId::proportional(20.0), theme::TEXT);
        }

        // The carousel.
        let slide = ctx.animate_value_with_time(ui.make_persistent_id("carousel"), self.bp.selected as f32, 0.28);
        // Leaves room above for the bar and below for title, hint and buttons.
        let tile_h = (rect.height() - 60.0 - 300.0).min(rect.height() * 0.44).clamp(110.0, 520.0) * (1.0 - 0.5 * open_t);
        let tile_w = tile_h * 0.72;
        let center = Pos2::new(rect.center().x, rect.top() + 64.0 + tile_h * 0.5);
        let mut clicked = None;
        let mut order: Vec<usize> = (0..count).collect();
        order.sort_by(|a, b| {
            let da = (*a as f32 - slide).abs();
            let db = (*b as f32 - slide).abs();
            db.total_cmp(&da)
        });
        for slot in order {
            let offset = slot as f32 - slide;
            if offset.abs() > 3.2 {
                continue;
            }
            let near = (1.0 - offset.abs().min(1.0)).max(0.0);
            let scale = 0.7 + 0.3 * near;
            let size = Vec2::new(tile_w, tile_h) * scale;
            let x = center.x + offset * tile_w * 1.12 + offset.signum() * (1.0 - near.min(1.0)).min(0.5) * 20.0;
            let tile = Rect::from_center_size(Pos2::new(x, center.y + (1.0 - near) * 18.0), size);
            let game = &self.installed[playable[slot]];
            let info = revlink_core::games::get(&game.id);
            let name = info.map(|i| i.display_name().to_owned()).unwrap_or_else(|| game.id.clone());
            let subtitle = info.map(|i| i.platform().to_owned()).unwrap_or_default();
            if near > 0.5 {
                theme::glow(&painter, tile, 0.0, theme::CYAN, near * 0.7);
            }
            let tile_painter = painter.with_clip_rect(tile);
            tile_painter.rect_filled(tile, 4.0, Color32::BLACK);
            match self.bp.art.cover(&ctx, &game.id) {
                Some(texture) => art::paint_cover(&tile_painter, tile, &texture, Color32::WHITE),
                None => art::paint_generated(&painter, tile, &game.id, &name, &subtitle, time),
            }
            let dim = (((1.0 - near) * 150.0).max(150.0 * open_t)).min(230.0) as u8;
            if dim > 0 {
                painter.rect_filled(tile, 4.0, Color32::from_black_alpha(dim));
            }
            painter.rect_stroke(tile, 4.0, Stroke::new(1.0 + 1.5 * near, theme::with_alpha(Color32::WHITE, (40.0 + 150.0 * near) as u8)), egui::StrokeKind::Outside);
            let response = ui.interact(tile, ui.make_persistent_id(("tile", slot)), if covered { egui::Sense::hover() } else { egui::Sense::click() });
            if response.clicked() {
                clicked = Some(slot);
            }
        }
        if let Some(slot) = clicked {
            self.bp.selected = slot;
        }

        // Title of the selected game.
        let running_id = self.running.as_ref().map(|r| r.game_id.clone());
        let busy = self.busy();
        let mut action = None;
        if let Some(game) = &selected_game {
            let info = revlink_core::games::get(&game.id);
            let name = info.map(|i| i.display_name().to_owned()).unwrap_or_else(|| game.id.clone());
            let meta = info
                .map(|i| {
                    [i.platform().to_owned(), i.genre().to_owned()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("   ·   ")
                })
                .unwrap_or_default();
            let y = center.y + tile_h * 0.5 + 26.0;
            let fade = 1.0 - open_t;
            painter.text(Pos2::new(rect.center().x, y), egui::Align2::CENTER_TOP, name, FontId::proportional(30.0 - 10.0 * open_t), theme::with_alpha(theme::TEXT, (255.0 * (1.0 - if self.bp.drawn == Layer::Online { 1.0 } else { 0.4 } * open_t)) as u8));
            painter.text(Pos2::new(rect.center().x, y + 44.0 - 14.0 * open_t), egui::Align2::CENTER_TOP, meta, FontId::proportional(16.0), theme::with_alpha(theme::DIM, (255.0 * fade) as u8));
            if open_t == 0.0 && self.bp.art.background(&ctx, &game.id).is_none() {
                let hint = format!("Art: add {0}.png (background) and {0}-cover.png (vertical cover) to {1}", game.id, ArtCache::folder().map(|p| p.display().to_string()).unwrap_or_default());
                painter.text(Pos2::new(rect.center().x, y + 94.0), egui::Align2::CENTER_TOP, hint, FontId::proportional(13.0), theme::with_alpha(theme::DIM, 170));
            }
            if open_t == 0.0 && running_id.as_deref() == Some(game.id.as_str()) {
                painter.text(Pos2::new(rect.center().x, y + 70.0), egui::Align2::CENTER_TOP, "●  RUNNING", FontId::proportional(15.0), theme::GOLD);
            }
        }

        // The button row.
        let gap = 14.0;
        let button_w = ((rect.width() - 80.0 - gap * 5.0) / 6.0).clamp(110.0, 200.0);
        let row_w = button_w * 6.0 + gap * 5.0;
        let row_y = rect.bottom() - 118.0;
        // Initial D THE ARCADE is offline only so far.
        let online_ok = selected_game.as_ref().is_some_and(|g| !revlink_core::games::get(&g.id).is_some_and(|i| i.is_idac()));
        let this_running = selected_game.as_ref().is_some_and(|g| running_id.as_deref() == Some(g.id.as_str()));
        for (n, button) in BUTTONS.iter().enumerate().filter(|_| open_t < 0.02) {
            let at = Pos2::new(rect.center().x - row_w / 2.0 + n as f32 * (button_w + gap), row_y);
            let (label, enabled) = match button {
                Button::Solo if this_running => ("Stop", true),
                Button::Solo => ("Play solo", selected_game.is_some() && !busy),
                Button::Online => ("Play online", online_ok && !busy),
                Button::Cards => ("Cards", true),
                Button::Input => ("Input", true),
                Button::Servers => ("Servers", true),
                Button::Settings => ("Settings", true),
            };
            let focused = self.bp.zone == Zone::Buttons && self.bp.button == n;
            let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(at, Vec2::new(button_w, 48.0))));
            let response = theme::flat_button(&mut slot, label, Vec2::new(button_w, 48.0), enabled, focused);
            if response.hovered() && enabled {
                self.bp.zone = Zone::Buttons;
                self.bp.button = n;
            }
            let pressed = response.clicked() || (accept && focused && enabled);
            if pressed {
                action = Some(match button {
                    Button::Solo if this_running => Action::Stop,
                    Button::Solo => Action::Solo(selected_game.clone().expect("enabled only with a game")),
                    Button::Online => Action::Online(selected_game.clone().expect("enabled only with a game")),
                    Button::Cards => Action::Cards,
                    Button::Input => Action::Open(Tab::Input),
                    Button::Servers => Action::Open(Tab::Online),
                    Button::Settings => Action::Open(Tab::Settings),
                });
            }
        }

        // The card carousel.
        if covered || open_t > 0.0 {
            let layer_nav: &[Nav] = if covered { nav } else { &[] };
            match self.bp.drawn {
                Layer::Online => self.online_layer(ui, rect, time, open_t, layer_nav),
                _ => self.cards_layer(ui, rect, time, open_t, layer_nav),
            }
        }

        // Bottom bar: status, and the keys.
        let bar = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 40.0), rect.right_bottom());
        painter.rect_filled(bar, 0.0, Color32::from_black_alpha(150));
        painter.text(bar.left_center() + Vec2::new(24.0, 0.0), egui::Align2::LEFT_CENTER, match (covered, self.bp.drawn) { (true, Layer::Online) => "◀ ▶ Choose      ▼ Options      Enter Select      Esc Back", (true, _) => "◀ ▶ Choose card      ▼ Actions      Enter Select      Esc Close", _ => "◀ ▶ Choose game      ▼ Menu      Enter Select      Esc Window" }, FontId::proportional(14.0), theme::DIM);
        if !self.status.is_empty() {
            painter.text(bar.right_center() - Vec2::new(24.0, 0.0), egui::Align2::RIGHT_CENTER, &self.status, FontId::proportional(14.0), theme::TEXT);
        }
        // The background fade and the carousel move, so keep drawing.
        ctx.request_repaint_after(std::time::Duration::from_millis(33));

        match action {
            Some(Action::Solo(game)) => self.launch_solo(&game),
            Some(Action::Online(game)) => self.open_online(game),
            Some(Action::Stop) => {
                if let Some(running) = &mut self.running {
                    // Reaped, and reported, by `poll_game` on a later frame.
                    running.stop();
                }
            }
            Some(Action::Open(tab)) => self.tab = tab,
            Some(Action::Cards) => self.open_cards(),
            None => {}
        }
    }
}
