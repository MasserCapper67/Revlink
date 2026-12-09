//! Playing online, on the main screen: a wheel of ways to play (host, a saved
//! server, another address), and once a match starts, a waiting room with
//! the seats.

use super::App;
use crate::bigpicture::{Layer, Nav, Zone};
use crate::menu::{pill, Kind};
use crate::motion;
use crate::play_ui::steps;
use crate::theme;
use eframe::egui::{self, Align, Color32, FontId, Layout, Pos2, Rect, Vec2};

#[derive(Clone, PartialEq)]
enum Tile {
    Host,
    Saved(String),
    Other,
}

/// Width over height of a tile.
const ASPECT: f32 = 1.5;
const FACE: Color32 = Color32::from_rgb(22, 28, 42);
const FACE_ON: Color32 = Color32::from_rgb(36, 47, 72);

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

impl App {
    fn online_tiles(&self) -> Vec<Tile> {
        let mut tiles = vec![Tile::Host];
        tiles.extend(self.cfg.servers.iter().filter(|s| !s.starts_with("127.0.0.1")).cloned().map(Tile::Saved));
        tiles.push(Tile::Other);
        tiles
    }

    /// Esc on a layer. On a running match it asks the match to end (it is
    /// never dropped silently); a finished one is closed.
    pub fn back_layer(&mut self) {
        match self.bp.layer {
            Layer::Online => {
                if let Some(s) = &self.session {
                    if s.ended.is_some() {
                        self.session = None;
                        self.close_online();
                    } else {
                        s.stop();
                    }
                } else {
                    self.close_online();
                }
            }
            _ => {
                self.bp.layer = Layer::None;
                self.bp.zone = Zone::Games;
            }
        }
    }

    fn close_online(&mut self) {
        self.online_dialog = None;
        self.bp.layer = Layer::None;
        self.bp.zone = Zone::Games;
    }

    pub fn online_layer(&mut self, ui: &mut egui::Ui, rect: Rect, time: f64, open_t: f32, nav: &[Nav]) {
        if self.session.is_some() {
            self.room_layer(ui, rect, time, open_t, nav);
        } else {
            self.setup_layer(ui, rect, time, open_t, nav);
        }
    }

    fn setup_layer(&mut self, ui: &mut egui::Ui, rect: Rect, time: f64, open_t: f32, nav: &[Nav]) {
        let ctx = ui.ctx().clone();
        let Some(mut d) = self.online_dialog.take() else { return };
        // Wangan rooms take up to four players, who drop in while others play;
        // F-Zero AX takes two to four cabinets, which all have to be there.
        let many = revlink_core::games::get(&d.game.id).is_some_and(|i| revlink_play::online::drop_in_game(i) || revlink_play::online::cabinet_link_game(i));
        let tiles = self.online_tiles();
        self.bp.online_tile = self.bp.online_tile.min(tiles.len() - 1);
        let mut start = false;
        let mut close = false;
        for n in nav {
            match (n, self.bp.zone) {
                (Nav::Left, Zone::Online) => {
                    self.bp.online_tile = self.bp.online_tile.saturating_sub(1);
                    self.bp.online_error.clear();
                }
                (Nav::Right, Zone::Online) => {
                    self.bp.online_tile = (self.bp.online_tile + 1).min(tiles.len() - 1);
                    self.bp.online_error.clear();
                }
                (Nav::Down | Nav::Accept, Zone::Online) => {
                    self.bp.zone = Zone::OnlineAction;
                    self.bp.card_action = 0;
                }
                (Nav::Up, Zone::OnlineAction) => self.bp.zone = Zone::Online,
                (Nav::Left, Zone::OnlineAction) => self.bp.card_action = 0,
                (Nav::Right, Zone::OnlineAction) => self.bp.card_action = 1,
                (Nav::Accept, Zone::OnlineAction) => {
                    if self.bp.card_action == 0 {
                        start = true;
                    } else {
                        close = true;
                    }
                }
                _ => {}
            }
        }
        let sel = self.bp.online_tile;
        let live = open_t > 0.9;
        let base = ui.painter_at(rect);

        // The wheel of tiles.
        let tile_h = (rect.height() * 0.24).clamp(90.0, 260.0);
        let tile_w = tile_h * ASPECT;
        let center = Pos2::new(rect.center().x, rect.top() + rect.height() * 0.5);
        if open_t < 0.05 {
            self.bp.online_wheel.snap(sel as f32);
        }
        let slide = self.bp.online_wheel.update(&ctx, sel as f32);
        let mut order: Vec<usize> = (0..tiles.len()).collect();
        order.sort_by(|a, b| (*b as f32 - slide).abs().total_cmp(&(*a as f32 - slide).abs()));
        let mut clicked = None;
        for slot in order {
            let offset = slot as f32 - slide;
            if offset.abs() > 3.2 {
                continue;
            }
            let near = (1.0 - offset.abs().min(1.0)).max(0.0);
            let pop = ((open_t - offset.abs() * 0.08) / 0.75).clamp(0.0, 1.0);
            let ease = motion::settle(pop);
            let mut painter = base.clone();
            painter.set_opacity(pop);
            let size = Vec2::new(tile_w, tile_h) * (0.72 + 0.28 * near) * (0.85 + 0.15 * ease);
            let x = center.x + offset * tile_w * 1.1 * (0.8 + 0.2 * ease);
            let bob = near * ((time as f32 * 1.1 + slot as f32).sin() * 3.5);
            let tile = Rect::from_center_size(Pos2::new(x, center.y + (1.0 - near) * 14.0 + (1.0 - ease) * 36.0 + bob), size);
            let (label, title, sub) = match &tiles[slot] {
                Tile::Host => ("HOST", "Host a match".to_owned(), if many { "Open a room for up to four players" } else { "Open a room for the other player" }),
                Tile::Saved(a) => ("JOIN", a.clone(), "A saved server"),
                Tile::Other => ("JOIN", "Another address".to_owned(), "Type where the host is"),
            };
            let radius = tile.height() * 0.07;
            painter.rect_filled(tile, radius, mix(FACE, FACE_ON, near));
            // A solid accent strip along the bottom edge marks the chosen tile.
            if near > 0.5 {
                let strip = Rect::from_min_max(Pos2::new(tile.left() + radius, tile.bottom() - 4.0), Pos2::new(tile.right() - radius, tile.bottom()));
                painter.rect_filled(strip, 2.0, theme::CYAN);
            }
            let k = tile.height() / 160.0;
            painter.text(tile.left_top() + Vec2::new(18.0 * k, 20.0 * k), egui::Align2::LEFT_CENTER, label, FontId::proportional(13.0 * k.max(0.8)), theme::CYAN);
            painter.text(tile.center() + Vec2::new(0.0, -4.0 * k), egui::Align2::CENTER_CENTER, title, FontId::proportional(24.0 * k.max(0.75)), theme::TEXT);
            painter.text(tile.center_bottom() + Vec2::new(0.0, -26.0 * k), egui::Align2::CENTER_CENTER, sub, FontId::proportional(13.0 * k.max(0.8)), theme::DIM);
            let dim = ((1.0 - near) * 140.0) as u8;
            if dim > 0 {
                painter.rect_filled(tile, radius, Color32::from_black_alpha(dim));
            }
            if live && pop >= 1.0 && ui.interact(tile, ui.make_persistent_id(("online-tile", slot)), egui::Sense::click()).clicked() {
                clicked = Some(slot);
            }
        }
        if let Some(slot) = clicked {
            if slot == sel {
                self.bp.zone = Zone::OnlineAction;
            } else {
                self.bp.online_tile = slot;
            }
        }

        // Fields and buttons for the chosen tile.
        let tile = tiles[sel].clone();
        let below = center.y + tile_h * 0.5 + 34.0;
        let mut out = base.clone();
        out.set_opacity(open_t);
        let hint = match &tile {
            Tile::Host if many => "The others need to reach this port (TCP and UDP): forward it on your router, or play on the same network. Your game starts at once; the others join while you play.",
            Tile::Host => "The other player needs to reach this port (TCP and UDP). On a home network, forward it on your router, or play on the same network.",
            Tile::Saved(_) => "Joins the room open on that server.",
            Tile::Other => "The address the host sees, like 192.168.1.20:27480.",
        };
        let row = Rect::from_min_size(Pos2::new(rect.center().x - 300.0, below), Vec2::new(600.0, 36.0));
        let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
        row_ui.set_opacity(open_t);
        row_ui.add_enabled_ui(live, |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let used = match &tile {
                Tile::Host if many => 470.0,
                Tile::Host => 330.0,
                Tile::Saved(_) => 250.0,
                Tile::Other => 470.0,
            };
            ui.add_space(((600.0_f32 - used) / 2.0).max(0.0));
            match &tile {
                Tile::Host => {
                    ui.label("Port");
                    ui.add(egui::TextEdit::singleline(&mut d.port).desired_width(70.0));
                    if many {
                        ui.label("Players");
                        egui::ComboBox::from_id_salt("room-players").width(50.0).selected_text(d.players.to_string()).show_ui(ui, |ui| {
                            for n in 2..=4u8 {
                                ui.selectable_value(&mut d.players, n, n.to_string());
                            }
                        });
                    }
                }
                Tile::Other => {
                    ui.label("Address");
                    ui.add(egui::TextEdit::singleline(&mut d.address).hint_text("192.168.1.20:27480").desired_width(240.0));
                }
                Tile::Saved(_) => {}
            }
            ui.label("Password (optional)");
            ui.add(egui::TextEdit::singleline(&mut d.password).password(true).desired_width(150.0));
        });
        out.text(Pos2::new(rect.center().x, below + 52.0), egui::Align2::CENTER_TOP, hint, FontId::proportional(13.0), theme::DIM);

        let can = match &tile {
            Tile::Other => !d.address.trim().is_empty(),
            _ => true,
        };
        let label = if tile == Tile::Host { "Open the room" } else { "Join" };
        let w0 = out.layout_no_wrap(label.to_owned(), FontId::proportional(15.0), theme::TEXT).size().x + 28.0;
        let w1 = out.layout_no_wrap("Back".to_owned(), FontId::proportional(15.0), theme::TEXT).size().x + 28.0;
        let total = w0 + w1 + 10.0;
        let pills = Rect::from_min_size(Pos2::new(rect.center().x - total / 2.0, below + 84.0), Vec2::new(total + 4.0, 34.0));
        let mut pills_ui = ui.new_child(egui::UiBuilder::new().max_rect(pills).layout(Layout::left_to_right(Align::Center)));
        pills_ui.set_opacity(open_t);
        let lit = self.bp.zone == Zone::OnlineAction;
        if pill(&mut pills_ui, label, can && live, lit && self.bp.card_action == 0, Kind::Normal).clicked() && can && live {
            start = true;
        }
        if pill(&mut pills_ui, "Back", live, lit && self.bp.card_action == 1, Kind::Normal).clicked() && live {
            close = true;
        }
        if !self.bp.online_error.is_empty() {
            out.text(Pos2::new(rect.center().x, below + 134.0), egui::Align2::CENTER_TOP, &self.bp.online_error, FontId::proportional(14.0), theme::GOLD);
        }

        if start && can {
            if self.busy() {
                self.bp.online_error = "A game is already running. Close it first.".to_owned();
            } else {
                let mut run = d.clone();
                match &tile {
                    Tile::Host => run.host = true,
                    Tile::Saved(a) => {
                        run.host = false;
                        run.address = a.clone();
                    }
                    Tile::Other => run.host = false,
                }
                match self.start_online(&ctx, &run) {
                    Ok(session) => {
                        self.bp.online_error.clear();
                        self.session = Some(session);
                        self.bp.zone = Zone::OnlineAction;
                        return;
                    }
                    Err(e) => self.bp.online_error = e,
                }
            }
        }
        if close {
            self.close_online();
            return;
        }
        self.online_dialog = Some(d);
    }

    /// The waiting room: the seats, where the match is, and how to end it.
    fn room_layer(&mut self, ui: &mut egui::Ui, rect: Rect, time: f64, open_t: f32, nav: &[Nav]) {
        let Some(s) = &self.session else { return };
        let ended = s.ended.is_some();
        let step = s.step();
        let seats = s.room.as_ref().map_or(2, |r| r.max_players.max(2)) as usize;
        let host_id = s.room.as_ref().map(|r| r.host);
        let members: Vec<(u8, String, bool)> = s
            .room
            .as_ref()
            .map(|r| r.members.iter().map(|m| (m.slot, m.nickname.clone(), Some(m.client_id) == host_id)).collect())
            .unwrap_or_default();
        let drop_in = s.room.as_ref().is_some_and(|r| r.drop_in);
        let linked = s.room.as_ref().is_some_and(|r| r.game_id == revlink_core::games::FZERO_AX);
        // A drop-in host plays at once and still has to tell others how to join.
        let room_full = members.len() >= seats;
        let share = s.share.clone().filter(|_| !ended && (s.seat.is_none() || (drop_in && !room_full)));
        let line = s.log.last().cloned();
        let heading = format!("ONLINE MATCH   ·   {}", s.game_name);
        let running = s.seat.filter(|_| !ended);
        let mut press = nav.iter().any(|n| matches!(n, Nav::Accept));

        let base = ui.painter_at(rect);
        let tile_h = (rect.height() * 0.24).clamp(90.0, 240.0);
        // Four seats must still fit the width.
        let tile_h = tile_h.min((rect.width() - 80.0) / (seats as f32 * 1.25 + (seats as f32 - 1.0) * 0.1));
        let tile_w = tile_h * 1.25;
        let center = Pos2::new(rect.center().x, rect.top() + rect.height() * 0.5);
        let mut title = base.clone();
        title.set_opacity(open_t);
        title.text(Pos2::new(rect.center().x, center.y - tile_h * 0.5 - 30.0), egui::Align2::CENTER_CENTER, heading, FontId::proportional(14.0), theme::DIM);
        let gap = 24.0;
        let total = seats as f32 * tile_w + (seats - 1) as f32 * gap;
        for i in 0..seats {
            let pop = ((open_t - i as f32 * 0.08) / 0.75).clamp(0.0, 1.0);
            let ease = motion::settle(pop);
            let mut painter = base.clone();
            painter.set_opacity(pop);
            let x = rect.center().x - total / 2.0 + tile_w * (i as f32 + 0.5) + gap * i as f32;
            let tile = Rect::from_center_size(Pos2::new(x, center.y + (1.0 - ease) * 36.0), Vec2::new(tile_w, tile_h) * (0.85 + 0.15 * ease));
            let radius = tile.height() * 0.07;
            let up = Vec2::new(0.0, -tile_h * 0.14);
            match members.iter().find(|m| m.0 as usize == i) {
                Some((_, name, is_host)) => {
                    painter.rect_filled(tile, radius, FACE_ON);
                    painter.circle_filled(tile.center() + up, tile_h * 0.2, theme::CYAN);
                    let initial = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                    painter.text(tile.center() + up, egui::Align2::CENTER_CENTER, initial, FontId::proportional(tile_h * 0.22), Color32::from_rgb(12, 16, 26));
                    painter.text(tile.center() + Vec2::new(0.0, tile_h * 0.2), egui::Align2::CENTER_CENTER, name, FontId::proportional(20.0), theme::TEXT);
                    painter.text(tile.center() + Vec2::new(0.0, tile_h * 0.36), egui::Align2::CENTER_CENTER, if *is_host { "HOST" } else { "PLAYER" }, FontId::proportional(12.0), theme::CYAN);
                }
                None => {
                    painter.rect_filled(tile, radius, FACE);
                    let pulse = 0.45 + 0.55 * (time as f32 * 2.2).sin().abs();
                    painter.circle_filled(tile.center() + up, tile_h * 0.2, Color32::from_rgb(40, 50, 74));
                    painter.text(tile.center() + Vec2::new(0.0, tile_h * 0.22), egui::Align2::CENTER_CENTER, "Waiting for a player…", FontId::proportional(15.0), theme::with_alpha(theme::DIM, (255.0 * pulse) as u8));
                }
            }
        }

        // Below the seats: the steps, how to join, the status, the button.
        let top = center.y + tile_h * 0.5 + 30.0;
        let col = Rect::from_min_size(Pos2::new(rect.center().x - 320.0, top), Vec2::new(640.0, 260.0));
        let mut col_ui = ui.new_child(egui::UiBuilder::new().max_rect(col).layout(Layout::top_down(Align::Center)));
        col_ui.set_opacity(open_t);
        steps(&mut col_ui, step, ended);
        col_ui.add_space(8.0);
        if let Some(share) = &share {
            col_ui.label(if drop_in || linked { "The others join with your address and this port:" } else { "The other player joins with your address and this port:" });
            col_ui.horizontal(|ui| {
                ui.add_space(((640.0_f32 - 170.0) / 2.0).max(0.0));
                ui.label(egui::RichText::new(format!("Port {share}")).monospace().size(18.0).color(theme::CYAN));
                if pill(ui, "Copy", true, false, Kind::Normal).clicked() {
                    ui.ctx().copy_text(share.clone());
                }
            });
            col_ui.label(egui::RichText::new("Over the internet that is your public IP (or your Tailscale / ZeroTier address). Forward this port on TCP and UDP.").size(13.0).color(theme::DIM));
        }
        if let Some(seat) = running {
            let text = if linked {
                format!("The game is running (cabinet {seat} of {seats}). Insert a coin; the game waits for every cabinet. If a player leaves, the match ends for everyone.")
            } else if drop_in {
                format!("The game is running (seat {seat}). To race the others: one races in Story with rival cars welcome (乱入歓迎); the others touch their card and answer YES to the rival battle question.")
            } else {
                format!("The game is running (seat {seat}). In the game, choose in-store versus (店内対戦).")
            };
            col_ui.label(egui::RichText::new(text).color(theme::GOLD));
        }
        if let Some(line) = &line {
            col_ui.label(egui::RichText::new(line).size(13.0).color(theme::DIM));
        }
        col_ui.add_space(10.0);
        let label = if ended {
            "Close"
        } else if running.is_some() {
            "Stop the game"
        } else {
            "Cancel"
        };
        let kind = if ended { Kind::Normal } else { Kind::Danger };
        if pill(&mut col_ui, label, open_t > 0.9, self.bp.zone == Zone::OnlineAction, kind).clicked() && open_t > 0.9 {
            press = true;
        }
        if press && open_t > 0.9 {
            if ended {
                self.session = None;
                self.close_online();
            } else if let Some(s) = &self.session {
                s.stop();
            }
        }
    }
}
