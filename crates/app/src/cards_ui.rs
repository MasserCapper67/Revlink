//! The save cards: a carousel of card tiles over the main menu, with the
//! actions for the focused card below it.

use super::App;
use crate::bigpicture::{Layer, Nav, Zone};
use crate::menu::{pill, Kind};
use crate::play_ui::modal_frame;
use crate::art::ArtCache;
use crate::pick::Target;
use crate::theme;
use eframe::egui::{self, Color32, FontId, Pos2, Rect, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use revlink_core::cards::{self, CardInfo, Family};
use revlink_core::config::Config;

/// A dialog that asks for a folder.
#[derive(Clone)]
pub enum CardDialog {
    Import,
    Export(CardInfo),
    Picture(CardInfo),
}

#[derive(Default)]
pub struct CardsState {
    pub export_dir: String,
    pub import_dir: String,
    pub picture_path: String,
    /// The card whose profile deletion awaits confirmation.
    /// A delete waiting for its confirmation: the card's id, whether the whole
    /// card goes (else only its profile), and when it was asked.
    pub confirm: Option<(String, bool, Instant)>,
    pub message: String,
    pub dialog: Option<CardDialog>,
    wheel: crate::motion::Spring,
    cache: Vec<CardInfo>,
    cache_at: Option<Instant>,
    /// The game the cached cards belong to.
    cache_game: String,
}

#[derive(Clone)]
enum Act {
    Use(String),
    Export(CardInfo),
    AskDelete(String, bool),
    Keep,
    Picture(CardInfo),
    DefaultPicture(String),
    Delete(CardInfo),
    DeleteCard(CardInfo),
    New,
    Import,
}

/// Standard card proportions, used when the user gave no card picture.
const CARD_ASPECT: f32 = 1.586;

fn age(modified: Option<std::time::SystemTime>) -> String {
    let Some(secs) = modified.and_then(|m| m.elapsed().ok()).map(|d| d.as_secs()) else { return "–".to_owned() };
    match secs {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

/// `1234 5678 ...`: the number in groups of four.
fn grouped(number: &str) -> String {
    number.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

impl App {
    /// Opens the card carousel on the card in the reader.
    pub fn open_cards(&mut self) {
        self.bp.layer = Layer::Cards;
        self.bp.zone = Zone::Cards;
        self.bp.card_action = 0;
        self.cards.confirm = None;
        self.cards.cache_at = None;
        if let Some(root) = Config::data_dir()
            && let Some(game) = self.selected_game_id()
        {
            let active = cards::active(&root, &game);
            let list = self.card_list(&root);
            self.bp.card = list.iter().position(|c| Some(&c.number) == active.as_ref()).unwrap_or(0);
        }
    }

    /// The cards, read from disk at most once a second.
    fn card_list(&mut self, root: &Path) -> Vec<CardInfo> {
        let game = self.selected_game_id().unwrap_or_default();
        let stale = self.cards.cache_game != game || self.cards.cache_at.is_none_or(|at| at.elapsed() > Duration::from_secs(1));
        if stale {
            let reader = cards::active(root, &game);
            self.cards.cache = cards::list(root, self.family_of(&game), reader.as_deref());
            if self.cards_only(&game) {
                for card in &mut self.cards.cache {
                    card.profile = None;
                }
            }
            self.cards.cache_game = game;
            self.cards.cache_at = Some(Instant::now());
        }
        self.cards.cache.clone()
    }

    /// Which saves a game keeps: Wangan Midnight has its own, Initial D's
    /// are the Initial D card database's.
    /// Initial D THE ARCADE shares Initial D's card list (one card
    /// database) but not Initial D Zero's profiles.
    pub fn family_of(&self, game_id: &str) -> Family {
        if self.listed_game(game_id).is_some_and(|g| g.is_wangan()) { Family::Wangan } else { Family::Idz }
    }

    fn listed_game(&self, game_id: &str) -> Option<&'static revlink_core::games::GameInfo> {
        revlink_core::games::get(game_id)
    }

    /// A game whose cards can only be made and chosen here, for now:
    /// Initial D THE ARCADE has no saves of its own yet, and deleting or
    /// importing a card would act on Initial D Zero's profiles.
    fn cards_only(&self, game_id: &str) -> bool {
        self.listed_game(game_id).is_some_and(|g| g.is_idac())
    }

    /// The installed games whose cards are of `family`.
    fn family_games(&self, family: Family) -> Vec<String> {
        self.installed.iter().map(|g| g.id.clone()).filter(|id| self.family_of(id) == family).collect()
    }

    fn selected_game_id(&self) -> Option<String> {
        self.playable().get(self.bp.selected).map(|&i| self.installed[i].id.clone())
    }

    /// The actions for tile `sel` (the last tile adds a card).
    fn card_actions(&self, list: &[CardInfo], sel: usize, active: Option<&str>) -> Vec<(&'static str, Kind, bool, Act)> {
        let busy = self.busy();
        let cards_only = self.cards_only(&self.selected_game_id().unwrap_or_default());
        let Some(card) = list.get(sel) else {
            if cards_only {
                return vec![("New card", Kind::Normal, !busy, Act::New)];
            }
            return vec![("New card", Kind::Normal, !busy, Act::New), ("Import…", Kind::Normal, !busy, Act::Import)];
        };
        // A delete waiting to be confirmed replaces every other action, so
        // nothing else can be hit by mistake. "Really delete" wakes up after
        // half a second, so a double-click cannot confirm it.
        if let Some((id, whole, since)) = &self.cards.confirm
            && *id == card.number
        {
            let armed = since.elapsed() >= Duration::from_millis(500);
            let yes = if *whole { Act::DeleteCard(card.clone()) } else { Act::Delete(card.clone()) };
            return vec![("Keep", Kind::Normal, true, Act::Keep), ("Really delete", Kind::Danger, !busy && armed, yes)];
        }
        let mut out = Vec::new();
        if active != Some(card.number.as_str()) {
            out.push(("Use this card", Kind::Normal, !busy, Act::Use(card.number.clone())));
        }
        out.push(("Change picture…", Kind::Normal, true, Act::Picture(card.clone())));
        if ArtCache::has_card_image(&card.number) {
            out.push(("Default picture", Kind::Normal, true, Act::DefaultPicture(card.number.clone())));
        }
        if card.profile.is_some() {
            out.push(("Export…", Kind::Normal, !busy, Act::Export(card.clone())));
            // A Wangan card is its save: deleting the save is deleting the card.
            if self.family_of(&self.selected_game_id().unwrap_or_default()) == Family::Idz {
                out.push(("Delete profile", Kind::Danger, !busy, Act::AskDelete(card.number.clone(), false)));
            }
        }
        if !cards_only {
            out.push(("Delete card", Kind::Danger, !busy, Act::AskDelete(card.number.clone(), true)));
        }
        out
    }

    /// Draws the carousel (when open) and handles its keys. `open_t` is the
    /// opening animation, 0 to 1.
    pub fn cards_layer(&mut self, ui: &mut egui::Ui, rect: Rect, time: f64, open_t: f32, nav: &[Nav]) {
        let ctx = ui.ctx().clone();
        let Some(root) = Config::data_dir() else { return };
        let game_id = self.selected_game_id().unwrap_or_default();
        if self.cards.export_dir.is_empty() {
            self.cards.export_dir = Self::default_export_dir();
        }
        let list = self.card_list(&root);
        let active = cards::active(&root, &game_id);
        let tiles = list.len() + 1;
        self.bp.card = self.bp.card.min(tiles - 1);
        let mut act: Option<Act> = None;

        // Keys.
        for n in nav {
            let actions = self.card_actions(&list, self.bp.card, active.as_deref());
            match (n, self.bp.zone) {
                (Nav::Left, Zone::Cards) | (Nav::Right, Zone::Cards) => {
                    let to = if *n == Nav::Left { self.bp.card.saturating_sub(1) } else { (self.bp.card + 1).min(tiles - 1) };
                    if to != self.bp.card {
                        self.bp.card = to;
                        self.bp.card_action = 0;
                        self.cards.confirm = None;
                    }
                }
                (Nav::Down | Nav::Accept, Zone::Cards) => self.bp.zone = Zone::CardActions,
                (Nav::Up, Zone::CardActions) => self.bp.zone = Zone::Cards,
                (Nav::Left, Zone::CardActions) => self.bp.card_action = self.bp.card_action.saturating_sub(1),
                (Nav::Right, Zone::CardActions) => self.bp.card_action = (self.bp.card_action + 1).min(actions.len().saturating_sub(1)),
                (Nav::Accept, Zone::CardActions) => {
                    if let Some((_, _, true, a)) = actions.get(self.bp.card_action) {
                        act = Some(a.clone());
                    }
                }
                _ => {}
            }
        }
        let actions = self.card_actions(&list, self.bp.card, active.as_deref());
        self.bp.card_action = self.bp.card_action.min(actions.len().saturating_sub(1));

        // The layer fades in and rises; its tiles take no clicks before it is up.
        let base_painter = ui.painter_at(rect);
                let live = open_t > 0.9 && self.cards.dialog.is_none();
        let rise = 0.0_f32;

        // Tile size from the user's card picture, or standard proportions.
        let aspect = CARD_ASPECT;
        let card_h = (rect.height() * 0.24).clamp(90.0, 270.0);
        let card_w = card_h * aspect;
        let center = Pos2::new(rect.center().x, rect.top() + rect.height() * 0.56 + rise);

        let slide = {
            let target = self.bp.card as f32;
            // A fresh opening starts on the card, not sweeping to it.
            if open_t < 0.05 {
                self.cards.wheel.snap(target);
            }
            self.cards.wheel.update(&ctx, target)
        };
        let mut order: Vec<usize> = (0..tiles).collect();
        order.sort_by(|a, b| (*b as f32 - slide).abs().total_cmp(&(*a as f32 - slide).abs()));
        let mut clicked = None;
        for slot in order {
            let offset = slot as f32 - slide;
            if offset.abs() > 3.2 {
                continue;
            }
            let near = (1.0 - offset.abs().min(1.0)).max(0.0);
            // Opening: the cards pop out one after another from the middle,
            // overshooting a little. `pop` is 0 to 1 per card.
            let pop = ((open_t - offset.abs() * 0.08) / 0.75).clamp(0.0, 1.0);
            // Elastic: shoots past its place and springs back.
            let pop_scale = crate::motion::settle(pop);
            let mut painter = base_painter.clone();
            painter.set_opacity(pop.min(1.0));
            let size = Vec2::new(card_w, card_h) * (0.72 + 0.28 * near) * (0.85 + 0.15 * pop_scale);
            let x = center.x + offset * card_w * 1.1 * (0.8 + 0.2 * pop_scale);
            let tile = Rect::from_center_size(Pos2::new(x, center.y + (1.0 - near) * 14.0 + (1.0 - pop_scale) * 36.0 + near * ((time as f32 * 1.1 + slot as f32).sin() * 3.5)), size);
            match list.get(slot) {
                Some(card) => {
                    match self.bp.art.card_image(&ctx, &card.number) {
                        Some(texture) => {
                            painter.image(texture.id(), tile, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        }
                        None => paint_card_face(&painter, tile, &card.number, time),
                    }
                }
                None => paint_add_tile(&painter, tile),
            }
            let dim = ((1.0 - near) * 140.0) as u8;
            if dim > 0 {
                painter.rect_filled(tile, tile.height() * 0.065, Color32::from_black_alpha(dim));
            }
            if live && pop >= 1.0 && ui.interact(tile, ui.make_persistent_id(("card", slot)), egui::Sense::click()).clicked() {
                clicked = Some(slot);
            }
        }
        if let Some(slot) = clicked {
            if slot == self.bp.card {
                self.bp.zone = Zone::CardActions;
            } else {
                self.bp.card = slot;
                self.bp.card_action = 0;
                self.cards.confirm = None;
            }
        }

        let mut painter = base_painter.clone();
        painter.set_opacity(open_t);
        // The focused card: its number, state and actions.
        let text_y = center.y + card_h * 0.5 + 26.0;
        match list.get(self.bp.card) {
            Some(card) => {
                painter.text(Pos2::new(rect.center().x, text_y), egui::Align2::CENTER_TOP, grouped(&card.number), FontId::monospace(22.0), theme::TEXT);
                let status = match &card.profile {
                    Some(p) if p.saved => match &p.summary {
                        Some(summary) => format!("{summary}  ·  saved {}", age(p.modified)),
                        None => format!("Profile saved {}", age(p.modified)),
                    },
                    Some(_) => "Profile created, not saved yet".to_owned(),
                    None => "No profile yet: the game creates one at the next login".to_owned(),
                };
                let line = if active.as_deref() == Some(card.number.as_str()) { format!("IN THE READER   ·   {status}") } else { status };
                painter.text(Pos2::new(rect.center().x, text_y + 34.0), egui::Align2::CENTER_TOP, line, FontId::proportional(15.0), theme::DIM);
            }
            None => {
                painter.text(Pos2::new(rect.center().x, text_y), egui::Align2::CENTER_TOP, "Add a card", FontId::proportional(24.0), theme::TEXT);
                painter.text(Pos2::new(rect.center().x, text_y + 34.0), egui::Align2::CENTER_TOP, "Make a new card, or import one you exported before", FontId::proportional(15.0), theme::DIM);
            }
        }
        // Actions: centred pills.
        let widths: Vec<f32> = actions.iter().map(|(label, ..)| painter.layout_no_wrap((*label).to_owned(), FontId::proportional(15.0), theme::TEXT).size().x + 28.0).collect();
        let total: f32 = widths.iter().sum::<f32>() + 10.0 * actions.len().saturating_sub(1) as f32;
        let row = Rect::from_min_size(Pos2::new(rect.center().x - total / 2.0, text_y + 70.0), Vec2::new(total + 4.0, 34.0));
        let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
        row_ui.set_opacity(open_t);
        for (n, (label, kind, enabled, a)) in actions.iter().enumerate() {
            let lit = self.bp.zone == Zone::CardActions && self.bp.card_action == n;
            let on = *enabled && live;
            if pill(&mut row_ui, label, on, lit, *kind).clicked() && on {
                self.bp.zone = Zone::CardActions;
                self.bp.card_action = n;
                act = Some(a.clone());
            }
        }
        if self.busy() {
            painter.text(Pos2::new(rect.center().x, text_y + 116.0), egui::Align2::CENTER_TOP, "A game is running. Close it before changing cards: the game saves into these files.", FontId::proportional(14.0), theme::GOLD);
        } else if let Some((_, whole, _)) = self.cards.confirm.clone().filter(|(number, ..)| list.get(self.bp.card).is_some_and(|c| c.number == *number)) {
            let text = if whole {
                "Delete this card? Its profile (a copy is kept), its picture and its place in the reader are removed."
            } else {
                "Delete this card's profile? A copy is kept, and the card starts over at the next login."
            };
            painter.text(Pos2::new(rect.center().x, text_y + 116.0), egui::Align2::CENTER_TOP, text, FontId::proportional(14.0), theme::GOLD);
        } else if !self.cards.message.is_empty() {
            painter.text(Pos2::new(rect.center().x, text_y + 116.0), egui::Align2::CENTER_TOP, &self.cards.message, FontId::proportional(14.0), theme::TEXT);
        }

        if let Some(a) = act {
            self.run_card_action(&root, &game_id, a);
        }
    }

    fn run_card_action(&mut self, root: &Path, game_id: &str, act: Act) {
        self.cards.cache_at = None;
        let family = self.family_of(game_id);
        match act {
            Act::Use(number) => {
                self.cards.message = match cards::set_active(root, game_id, &number) {
                    Ok(()) => format!("Card {number} is in the reader."),
                    Err(e) => format!("Could not change the card: {e}"),
                };
            }
            Act::Export(card) => self.cards.dialog = Some(CardDialog::Export(card)),
            Act::Import => self.cards.dialog = Some(CardDialog::Import),
            Act::AskDelete(number, whole) => {
                self.cards.confirm = Some((number, whole, Instant::now()));
                // The cursor lands on Keep, the safe choice.
                self.bp.card_action = 0;
            }
            Act::Keep => self.cards.confirm = None,
            Act::Picture(card) => self.cards.dialog = Some(CardDialog::Picture(card)),
            Act::DefaultPicture(number) => {
                self.bp.art.clear_card_image(&number);
                self.cards.message = "Back to the default picture.".to_owned();
            }
            Act::Delete(card) => {
                self.cards.confirm = None;
                self.cards.message = match cards::delete_profile(root, family, &card) {
                    Ok(backup) => format!("Profile removed. A copy is kept in {}.", backup.display()),
                    Err(e) => format!("Could not delete: {e}"),
                };
            }
            Act::DeleteCard(card) => {
                self.cards.confirm = None;
                self.cards.message = match cards::delete_card(root, family, &card, &self.family_games(family)) {
                    Ok(done) => {
                        // The picture belongs to the card number, which the
                        // other game may still use.
                        if !cards::used_by_other_family(root, family, &card.number) {
                            self.bp.art.clear_card_image(&card.number);
                        }
                        self.bp.zone = Zone::Cards;
                        self.bp.card_action = 0;
                        let mut text = format!("Card {} deleted.", card.number);
                        if let Some(backup) = done.backup {
                            text += &format!(" Its profile is kept in {}.", backup.display());
                        }
                        if let Some(other) = done.replacement {
                            text += &format!(" Card {other} is in the reader now.");
                        }
                        text
                    }
                    Err(e) => format!("Could not delete the card: {e}"),
                };
            }
            Act::New => {
                let number = cards::new_number();
                self.cards.message = match cards::register(root, family, &number).and_then(|_| cards::set_active(root, game_id, &number)) {
                    Ok(()) => {
                        // Show the new card.
                        let list = self.card_list(root);
                        self.bp.card = list.iter().position(|c| c.number == number).unwrap_or(self.bp.card);
                        format!("New card {number} is in the reader. The game makes its profile at the first login.")
                    }
                    Err(e) => format!("Could not make a card: {e}"),
                };
            }
        }
    }

    /// The folder dialog of Import and Export.
    pub fn cards_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.cards.dialog.clone() else { return };
        let Some(root) = Config::data_dir() else { return };
        let (title, hint) = match &dialog {
            CardDialog::Import => ("IMPORT A CARD", "The folder a card was exported to."),
            CardDialog::Export(_) => ("EXPORT A CARD", "Where to put the folder of this card."),
            CardDialog::Picture(_) => ("CARD PICTURE", "Drop any picture on this window, or type its path (png, jpg, webp)."),
        };
        // A picture dropped on the window fills the path.
        if matches!(dialog, CardDialog::Picture(_))
            && let Some(path) = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| Some(f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty())))
        {
            self.cards.picture_path = path.display().to_string();
        }
        // What the file explorer returned for this dialog.
        if let Some((target, path)) = self.picker.take() {
            let text = path.display().to_string();
            match target {
                Target::CardImport => self.cards.import_dir = text,
                Target::CardExport => self.cards.export_dir = text,
                Target::CardPicture => self.cards.picture_path = text,
                _ => {}
            }
        }
        let mut go = false;
        let mut close = false;
        let mut browse = false;
        let modal = egui::Modal::new(egui::Id::NULL.with("cards-modal"))
            .area(egui::Modal::default_area(egui::Id::NULL.with("cards-modal")).fade_in(false))
            .backdrop_color(Color32::from_black_alpha(170))
            .frame(modal_frame())
            .show(ctx, |ui| {
                ui.set_width(480.0);
                ui.label(egui::RichText::new(title).size(13.0).color(theme::DIM));
                ui.label(hint);
                let field = match &dialog {
                    CardDialog::Import => &mut self.cards.import_dir,
                    CardDialog::Export(_) => &mut self.cards.export_dir,
                    CardDialog::Picture(_) => &mut self.cards.picture_path,
                };
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(field).desired_width(340.0).hint_text("/path/to/folder"));
                    if pill(ui, "Browse…", !self.picker.busy(), false, Kind::Normal).clicked() {
                        browse = true;
                    }
                });
                if let Some(e) = &self.picker.error {
                    ui.colored_label(theme::GOLD, e);
                }
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, match &dialog { CardDialog::Import => "Import", CardDialog::Export(_) => "Export", CardDialog::Picture(_) => "Use picture" }, true, true, Kind::Normal).clicked() {
                        go = true;
                    }
                    if pill(ui, "Cancel", true, false, Kind::Normal).clicked() {
                        close = true;
                    }
                });
            });
        if modal.should_close() {
            close = true;
        }
        if browse {
            let (target, file, start) = match &dialog {
                CardDialog::Import => (Target::CardImport, false, self.cards.import_dir.clone()),
                CardDialog::Export(_) => (Target::CardExport, false, self.cards.export_dir.clone()),
                CardDialog::Picture(_) => (Target::CardPicture, true, String::new()),
            };
            let start = Some(PathBuf::from(start.trim())).filter(|p| !p.as_os_str().is_empty());
            self.picker.open(ctx, target, file, start);
        }
        if go {
            self.cards.cache_at = None;
            let family = self.family_of(&self.selected_game_id().unwrap_or_default());
            self.cards.message = match &dialog {
                CardDialog::Import => match cards::import(&root, family, Path::new(self.cards.import_dir.trim())) {
                    Ok(card) => format!("Imported card {}.", card.number),
                    Err(e) => format!("Could not import: {e}"),
                },
                CardDialog::Picture(card) => match self.bp.art.set_card_image(Path::new(self.cards.picture_path.trim().trim_matches('\'').trim_matches('"')), &card.number) {
                    Ok(()) => "The card has its new picture.".to_owned(),
                    Err(e) => format!("Could not use that picture: {e}"),
                },
                CardDialog::Export(card) => match cards::export(&root, family, card, &PathBuf::from(self.cards.export_dir.trim())) {
                    Ok(folder) => format!("Exported to {}.", folder.display()),
                    Err(e) => format!("Could not export: {e}"),
                },
            };
            self.cards.dialog = None;
        } else if close {
            self.cards.dialog = None;
        }
    }
}

/// The default card face: black with the pink Aime swirl, drawn in code
/// (a look-alike, not Sega's artwork).
fn paint_card_face(painter: &egui::Painter, rect: Rect, _number: &str, time: f64) {
    let radius = rect.height() * 0.065;
    let pink = Color32::from_rgb(226, 34, 104);
    painter.rect_filled(rect, radius, Color32::from_rgb(12, 12, 14));
    let clip = painter.with_clip_rect(rect);
    let h = rect.height();
    let c = rect.left_top() + Vec2::new(h * 0.62, h * 0.52);
    clip.circle_filled(c, h * 0.44, pink);
    // A slow sheen across the swirl.
    let sheen = ((time * 0.35).sin() as f32 * 0.5 + 0.5) * h * 0.7;
    clip.circle_filled(c + Vec2::new(sheen - h * 0.35, -h * 0.1), h * 0.1, Color32::from_rgba_unmultiplied(255, 190, 210, 60));
    clip.circle_filled(c + Vec2::new(-h * 0.07, -h * 0.1), h * 0.22, Color32::from_rgb(12, 12, 14));
    clip.line_segment([c + Vec2::new(-h * 0.3, h * 0.27), c + Vec2::new(h * 0.1, h * 0.3)], Stroke::new(h * 0.1, Color32::from_rgb(12, 12, 14)));
    clip.circle_filled(c + Vec2::new(-h * 0.3, h * 0.27), h * 0.05, Color32::from_rgb(12, 12, 14));
    clip.circle_filled(c + Vec2::new(h * 0.1, h * 0.3), h * 0.05, Color32::from_rgb(12, 12, 14));
    painter.text(rect.right_bottom() + Vec2::new(-rect.width() * 0.07, -h * 0.12), egui::Align2::RIGHT_CENTER, "aime", FontId::proportional(h * 0.15), Color32::WHITE);
}

/// The last tile: add a card.
fn paint_add_tile(painter: &egui::Painter, rect: Rect) {
    let radius = rect.height() * 0.07;
    painter.rect_filled(rect, radius, theme::with_alpha(Color32::WHITE, 12));
    painter.rect_stroke(rect, radius, Stroke::new(1.5, theme::with_alpha(Color32::WHITE, 70)), egui::StrokeKind::Inside);
    painter.text(rect.center() - Vec2::new(0.0, rect.height() * 0.05), egui::Align2::CENTER_CENTER, "+", FontId::proportional(rect.height() * 0.4), theme::with_alpha(theme::TEXT, 200));
}
