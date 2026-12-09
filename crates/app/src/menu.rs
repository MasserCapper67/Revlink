#![allow(dead_code)] // the sub-menu kit is used by the screens restyled next
//! The shared look of the sub-menus: a screen frame over the blurred game
//! background, rows the keyboard, pad or wheel can focus, and small buttons.

use eframe::egui::{self, emath::easing, Align, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use crate::bigpicture::Nav;
use crate::{theme, App, Tab};

#[derive(Default)]
pub struct MenuState {
    /// The focused row, and the focused button inside it.
    pub focus: usize,
    pub sub: usize,
    /// Rows drawn last frame, to keep the focus inside them.
    count: usize,
    tab: Option<Tab>,
}

/// What a row can react to while it has the focus.
pub struct RowCtx<'a> {
    pub focused: bool,
    nav: &'a [Nav],
    pub sub: &'a mut usize,
}

impl RowCtx<'_> {
    /// -1 or +1 when Left or Right was pressed on this row.
    pub fn step(&self) -> i32 {
        let mut step = 0;
        for n in self.nav {
            match n {
                Nav::Left => step -= 1,
                Nav::Right => step += 1,
                _ => {}
            }
        }
        step.clamp(-1, 1)
    }

    pub fn accepted(&self) -> bool {
        self.nav.contains(&Nav::Accept)
    }
}

/// The rows of one screen, laid out top to bottom.
pub struct Rows {
    index: usize,
    focus: usize,
    nav: Vec<Nav>,
    sub: usize,
    moved: bool,
    bar: egui::layers::ShapeIdx,
    focus_rect: Option<Rect>,
    clicked: Option<usize>,
}

impl Rows {
    fn begin(ui: &egui::Ui, state: &MenuState, nav: &[Nav], moved: bool) -> Rows {
        Rows {
            index: 0,
            focus: state.focus,
            nav: nav.to_vec(),
            sub: state.sub,
            moved,
            bar: ui.painter().add(Shape::Noop),
            focus_rect: None,
            clicked: None,
        }
    }

    /// A line of text that cannot be focused.
    pub fn note(&self, ui: &mut egui::Ui, text: &str, color: Color32) {
        ui.add_space(2.0);
        ui.label(egui::RichText::new(text).color(color));
    }

    /// A section title.
    pub fn heading(&self, ui: &mut egui::Ui, text: &str) {
        ui.add_space(8.0);
        ui.label(egui::RichText::new(text.to_uppercase()).size(13.0).color(theme::DIM));
    }

    /// A focusable row of `height`. `add` draws its contents, left to right.
    pub fn row(&mut self, ui: &mut egui::Ui, height: f32, add: impl FnOnce(&mut egui::Ui, &mut RowCtx)) {
        let i = self.index;
        self.index += 1;
        let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
        let focused = i == self.focus;
        let hover = ui.ctx().animate_bool_with_time(response.id, response.hovered() && !focused, 0.12);
        if hover > 0.0 {
            ui.painter().rect_filled(rect, 6.0, theme::with_alpha(Color32::WHITE, (14.0 * hover) as u8));
        }
        if focused {
            self.focus_rect = Some(rect);
            if self.moved {
                ui.scroll_to_rect(rect, None);
            }
        }
        if response.clicked() {
            self.clicked = Some(i);
        }
        let inner = rect.shrink2(Vec2::new(14.0, 4.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(Align::Center)));
        let nav: &[Nav] = if focused { &self.nav } else { &[] };
        add(&mut child, &mut RowCtx { focused, nav, sub: &mut self.sub });
    }

    fn finish(self, ui: &egui::Ui, state: &mut MenuState) {
        state.count = self.index;
        state.sub = self.sub;
        if let Some(i) = self.clicked {
            if state.focus != i {
                state.sub = 0;
            }
            state.focus = i;
        }
        // One highlight bar that glides to the focused row.
        if let Some(rect) = self.focus_rect {
            let ctx = ui.ctx();
            let y = ctx.animate_value_with_time(ui.make_persistent_id("bar-y"), rect.min.y, 0.14);
            let h = ctx.animate_value_with_time(ui.make_persistent_id("bar-h"), rect.height(), 0.14);
            let bar = Rect::from_min_size(Pos2::new(rect.min.x, y), Vec2::new(rect.width(), h));
            ui.painter().set(
                self.bar,
                Shape::Vec(vec![
                    Shape::rect_filled(bar, 6.0, theme::with_alpha(theme::CYAN, 38)),
                    Shape::rect_filled(Rect::from_min_size(bar.min, Vec2::new(3.0, bar.height())), 2.0, theme::CYAN),
                ]),
            );
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Normal,
    Danger,
}

/// A small flat button. `lit` shows the keyboard or pad selection.
pub fn pill(ui: &mut egui::Ui, label: &str, enabled: bool, lit: bool, kind: Kind) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(15.0), theme::TEXT);
    let size = Vec2::new(galley.size().x + 28.0, 32.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hot = enabled && (lit || response.hovered());
    let t = ui.ctx().animate_bool_with_time(response.id, hot, 0.12);
    let accent = if kind == Kind::Danger { Color32::from_rgb(214, 90, 90) } else { theme::CYAN };
    let painter = ui.painter();
    painter.rect_filled(rect, 5.0, theme::with_alpha(accent, (24.0 + 70.0 * t) as u8));
    painter.rect_stroke(rect, 5.0, Stroke::new(1.0, theme::with_alpha(accent, (70.0 + 150.0 * t) as u8)), egui::StrokeKind::Inside);
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(15.0), if enabled { theme::TEXT } else { theme::with_alpha(theme::DIM, 150) });
    response
}

/// `◀ text ▶`: returns -1 or +1 when a side was chosen (click, Left, Right).
pub fn choice(ui: &mut egui::Ui, rc: &RowCtx, text: &str, can_step: bool) -> i32 {
    let mut step = if can_step { rc.step() } else { 0 };
    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        if pill(ui, "▶", can_step, false, Kind::Normal).clicked() {
            step = 1;
        }
        ui.label(egui::RichText::new(text).size(17.0));
        if pill(ui, "◀", can_step, false, Kind::Normal).clicked() {
            step = -1;
        }
    });
    step
}

impl App {
    /// A sub-menu screen: the blurred game background, a panel with a title,
    /// and `body` laid out in rows. Slides in when the screen opens.
    pub fn screen(&mut self, ui: &mut egui::Ui, title: &str, nav: &[Nav], body: impl FnOnce(&mut App, &mut egui::Ui, &mut Rows)) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        // The screenshot tool takes frame 5, in the middle of the motion.
        let enter = if self.screenshot.is_some() {
            1.0
        } else {
            ctx.animate_bool_with_time_and_easing(ui.make_persistent_id(("enter", title)), true, 0.24, easing::cubic_out)
        };
        if enter < 1.0 {
            ctx.request_repaint();
        }
        let painter = ui.painter_at(rect);
        self.paint_backdrop(&ctx, &painter, rect, enter);

        // Up and Down move the focus; the rest goes to the focused row.
        let mut moved = false;
        if self.menu.tab != Some(self.tab) {
            self.menu.tab = Some(self.tab);
            self.menu.focus = 0;
            self.menu.sub = 0;
        }
        let last = self.menu.count.saturating_sub(1);
        for n in nav {
            match n {
                Nav::Up => {
                    self.menu.focus = self.menu.focus.saturating_sub(1);
                    self.menu.sub = 0;
                    moved = true;
                }
                Nav::Down => {
                    self.menu.focus = (self.menu.focus + 1).min(last);
                    self.menu.sub = 0;
                    moved = true;
                }
                _ => {}
            }
        }

        // Panel.
        let width = (rect.width() - 80.0).min(1000.0);
        let slide = (1.0 - enter) * 24.0;
        let panel = Rect::from_min_max(
            Pos2::new(rect.center().x - width / 2.0, rect.top() + 64.0 + slide),
            Pos2::new(rect.center().x + width / 2.0, rect.bottom() - 56.0 + slide),
        );
        painter.rect_filled(panel, 10.0, Color32::from_rgba_unmultiplied(16, 20, 30, (228.0 * enter) as u8));
        painter.rect_stroke(panel, 10.0, Stroke::new(1.0, theme::with_alpha(Color32::WHITE, (26.0 * enter) as u8)), egui::StrokeKind::Inside);

        // Bars.
        painter.rect_filled(Rect::from_min_size(rect.left_top(), Vec2::new(rect.width(), 44.0)), 0.0, Color32::from_black_alpha(120));
        painter.text(rect.left_top() + Vec2::new(24.0, 22.0), egui::Align2::LEFT_CENTER, "REVLINK", FontId::proportional(18.0), theme::TEXT);
        let bar = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - 40.0), rect.right_bottom());
        painter.rect_filled(bar, 0.0, Color32::from_black_alpha(150));
        painter.text(
            bar.left_center() + Vec2::new(24.0, 0.0),
            egui::Align2::LEFT_CENTER,
            "▲▼ Select      ◀▶ Change      Enter Confirm      Esc Back",
            FontId::proportional(14.0),
            theme::DIM,
        );
        if !self.status.is_empty() {
            painter.text(bar.right_center() - Vec2::new(24.0, 0.0), egui::Align2::RIGHT_CENTER, &self.status, FontId::proportional(14.0), theme::TEXT);
        }

        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(panel.shrink(26.0)));
        inner.set_opacity(enter);
        let mut back = false;
        inner.horizontal(|ui| {
            if pill(ui, "◀  Back", true, false, Kind::Normal).clicked() {
                back = true;
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(title).size(26.0).color(theme::TEXT));
        });
        let (line, _) = inner.allocate_exact_size(Vec2::new(inner.available_width(), 2.0), Sense::hover());
        inner.painter().rect_filled(Rect::from_min_size(line.min, Vec2::new(64.0, 2.0)), 1.0, theme::CYAN);
        inner.add_space(6.0);

        let menu = &mut self.menu;
        let mut rows = Rows::begin(&inner, menu, nav, moved);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut inner, |ui| {
            body(self, ui, &mut rows);
        });
        rows.finish(&inner, &mut self.menu);
        if back {
            self.tab = Tab::Library;
        }
    }

    /// The selected game's picture, sharp or blurred (`blur` 0 to 1).
    pub fn paint_backdrop(&mut self, ctx: &egui::Context, painter: &egui::Painter, rect: Rect, blur: f32) {
        painter.rect_filled(rect, 0.0, theme::BG);
        let mut id = self.bp.bg_now.clone();
        if id.is_empty() {
            id = self.playable().first().map(|&i| self.installed[i].id.clone()).unwrap_or_default();
        }
        if id.is_empty() {
            return;
        }
        if let Some(sharp) = self.bp.art.background(ctx, &id) {
            let shade = (80.0 * (1.0 - blur)) as u8;
            crate::art::paint_cover(painter, rect, &sharp, Color32::from_rgba_unmultiplied(shade, shade, shade, (255.0 * (1.0 - blur)) as u8));
        }
        if let Some(soft) = self.bp.art.blurred(ctx, &id) {
            let shade = (90.0 * blur) as u8;
            crate::art::paint_cover(painter, rect, &soft, Color32::from_rgba_unmultiplied(shade, shade, shade, (255.0 * blur) as u8));
        }
    }
}
