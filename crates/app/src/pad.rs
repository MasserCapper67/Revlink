//! A live picture of the game pad: what it reads, and how the game will
//! see it. Reading is done with gilrs; the drawing is plain flat shapes.

use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Vec2};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs};
use revlink_core::input::ControllerConfig;

/// What a pad is doing right now. Sticks run -1 to 1 with up positive.
#[derive(Clone, Default)]
pub struct PadState {
    pub a: bool,
    pub b: bool,
    pub x: bool,
    pub y: bool,
    pub lb: bool,
    pub rb: bool,
    pub back: bool,
    pub start: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub left_click: bool,
    pub right_click: bool,
    pub lx: f32,
    pub ly: f32,
    pub rx: f32,
    pub ry: f32,
    pub lt: f32,
    pub rt: f32,
}

impl PadState {
    /// The buttons held now; for learning a control's pad button.
    pub fn held(&self) -> Vec<revlink_core::input::PadButton> {
        use revlink_core::input::PadButton as P;
        [
            (self.a, P::A),
            (self.b, P::B),
            (self.x, P::X),
            (self.y, P::Y),
            (self.lb, P::Lb),
            (self.rb, P::Rb),
            (self.back, P::Back),
            (self.start, P::Start),
            (self.left_click, P::LeftStick),
            (self.right_click, P::RightStick),
            (self.up, P::Up),
            (self.down, P::Down),
            (self.left, P::Left),
            (self.right, P::Right),
        ]
        .into_iter()
        .filter_map(|(held, button)| held.then_some(button))
        .collect()
    }

    /// A made-up state for screenshots (no pad needed).
    pub fn demo() -> PadState {
        PadState { a: true, rb: true, up: true, lx: -0.55, ly: 0.2, rx: 0.1, ry: -0.3, rt: 0.7, lt: 0.0, ..Default::default() }
    }
}

#[derive(Default)]
pub struct PadReader {
    gilrs: Option<Gilrs>,
    failed: Option<String>,
    tried: bool,
    last: Option<GamepadId>,
    pub name: Option<String>,
    pub state: PadState,
    /// Show the made-up state of `PadState::demo` (screenshots).
    pub demo: bool,
    /// Buttons held when a pad button "Learn" started: only a new press
    /// counts.
    learn_held: Vec<revlink_core::input::PadButton>,
}

fn axis(v: f32) -> f32 {
    if v.abs() < 0.001 { 0.0 } else { v.clamp(-1.0, 1.0) }
}

impl PadReader {
    /// Starts learning: the buttons held now are ignored until released.
    pub fn start_learning(&mut self) {
        self.learn_held = self.state.held();
    }

    /// A button pressed since `start_learning`, if any.
    pub fn learnt(&mut self) -> Option<revlink_core::input::PadButton> {
        let held = self.state.held();
        self.learn_held.retain(|b| held.contains(b));
        held.into_iter().find(|b| !self.learn_held.contains(b))
    }

    /// Reads the pad that last sent input (else the first one found). Starts
    /// the library on first use; a failure is kept as a message.
    pub fn poll(&mut self) {
        if self.demo {
            self.name = Some("Demo controller".to_owned());
            self.state = PadState::demo();
            return;
        }
        if !self.tried {
            self.tried = true;
            match Gilrs::new() {
                Ok(g) => self.gilrs = Some(g),
                Err(e) => self.failed = Some(e.to_string()),
            }
        }
        let Some(g) = &mut self.gilrs else { return };
        while let Some(event) = g.next_event() {
            match event.event {
                EventType::Disconnected if self.last == Some(event.id) => self.last = None,
                EventType::Connected | EventType::Disconnected => {}
                _ => self.last = Some(event.id),
            }
        }
        let id = self.last.filter(|id| g.connected_gamepad(*id).is_some()).or_else(|| g.gamepads().find(|(_, p)| p.is_connected()).map(|(id, _)| id));
        let Some(id) = id else {
            self.name = None;
            self.state = PadState::default();
            return;
        };
        let pad = g.gamepad(id);
        self.name = Some(pad.name().to_owned());
        // Without an SDL mapping for the pad (the GameSir G7 SE has none in
        // gilrs 0.11), gilrs names the kernel's codes by their aliases:
        // 0x133 is "North" and 0x134 "West". The kernel's Xbox driver
        // (xpad) sends 0x133 for X and 0x134 for Y, and F-Zero AX's mapping
        // (`triforce::KernelPad`) follows xpad, so read them that way.
        let (x_button, y_button) = if cfg!(target_os = "linux") && pad.mapping_source() == gilrs::MappingSource::Driver {
            (Button::North, Button::West)
        } else {
            (Button::West, Button::North)
        };
        let trigger = |button: Button, z: Axis| -> f32 {
            let by_button = pad.button_data(button).map_or(0.0, |d| d.value()).max(if pad.is_pressed(button) { 1.0 } else { 0.0 });
            // Some drivers report triggers as an axis from -1 (rest) to 1.
            let by_axis = (pad.value(z) + 1.0) / 2.0;
            by_button.max(if pad.axis_data(z).is_some() && by_axis > 0.0 && by_axis < 1.01 && pad.value(z) != 0.0 { by_axis } else { 0.0 })
        };
        self.state = PadState {
            a: pad.is_pressed(Button::South),
            b: pad.is_pressed(Button::East),
            x: pad.is_pressed(x_button),
            y: pad.is_pressed(y_button),
            lb: pad.is_pressed(Button::LeftTrigger),
            rb: pad.is_pressed(Button::RightTrigger),
            back: pad.is_pressed(Button::Select),
            start: pad.is_pressed(Button::Start),
            up: pad.is_pressed(Button::DPadUp),
            down: pad.is_pressed(Button::DPadDown),
            left: pad.is_pressed(Button::DPadLeft),
            right: pad.is_pressed(Button::DPadRight),
            left_click: pad.is_pressed(Button::LeftThumb),
            right_click: pad.is_pressed(Button::RightThumb),
            lx: axis(pad.value(Axis::LeftStickX)),
            ly: axis(pad.value(Axis::LeftStickY)),
            rx: axis(pad.value(Axis::RightStickX)),
            ry: axis(pad.value(Axis::RightStickY)),
            lt: trigger(Button::LeftTrigger2, Axis::LeftZ),
            rt: trigger(Button::RightTrigger2, Axis::RightZ),
        };
    }

    pub fn message(&self) -> Option<String> {
        if let Some(e) = &self.failed {
            return Some(format!("Controller support could not start: {e}"));
        }
        if self.name.is_none() {
            return Some("No controller found. Connect one and press a button.".to_owned());
        }
        None
    }
}

const BODY: Color32 = Color32::from_rgb(38, 46, 66);
const PART: Color32 = Color32::from_rgb(26, 32, 47);
const WELL: Color32 = Color32::from_rgb(18, 22, 33);
const LIT: Color32 = theme::CYAN;
const ZONE: Color32 = Color32::from_rgb(44, 52, 76);

/// Draws the pad in a box about 600 by 330 and returns the space used.
/// Parts light up when pressed; sticks move; the triggers fill. The grey band
/// in the left stick shows the dead zone: only left and right steer.
pub fn draw(ui: &mut egui::Ui, state: &PadState, cfg: &ControllerConfig) {
    let avail = ui.available_width().min(640.0);
    let scale = (avail / 600.0).clamp(0.6, 1.3);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(600.0, 330.0) * scale, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let at = |x: f32, y: f32| rect.left_top() + Vec2::new(x, y) * scale;
    let k = scale;
    let font = |s: f32| FontId::proportional(s * k.max(0.85));
    let part = |pressed: bool| if pressed { LIT } else { PART };

    // Triggers: they fill as they are pulled.
    for (x, name, value, role) in [(90.0, "LT", state.lt, "Brake"), (410.0, "RT", state.rt, "Accelerate")] {
        let r = Rect::from_min_size(at(x, 0.0), Vec2::new(100.0, 44.0) * k);
        painter.rect_filled(r, 8.0 * k, PART);
        let fill = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - r.height() * value.clamp(0.0, 1.0)), r.right_bottom());
        painter.with_clip_rect(r).rect_filled(fill.intersect(r), 8.0 * k, LIT);
        painter.text(r.center(), Align2::CENTER_CENTER, format!("{name}  {role}"), font(12.0), if value > 0.5 { Color32::from_rgb(10, 14, 24) } else { theme::TEXT });
    }
    // Bumpers.
    for (x, lit, text) in [(60.0, state.lb, "LB  Shift down"), (390.0, state.rb, "RB  Shift up")] {
        let r = Rect::from_min_size(at(x, 52.0), Vec2::new(150.0, 26.0) * k);
        painter.rect_filled(r, 8.0 * k, part(lit));
        painter.text(r.center(), Align2::CENTER_CENTER, text, font(12.0), if lit { Color32::from_rgb(10, 14, 24) } else { theme::TEXT });
    }
    // The body.
    painter.rect_filled(Rect::from_min_max(at(70.0, 84.0), at(530.0, 250.0)), 60.0 * k, BODY);
    painter.circle_filled(at(135.0, 250.0), 78.0 * k, BODY);
    painter.circle_filled(at(465.0, 250.0), 78.0 * k, BODY);

    // Left stick: the dead zone is a band down the middle (only X steers).
    let lc = at(160.0, 150.0);
    let stick_r = 44.0 * k;
    painter.circle_filled(lc, stick_r, WELL);
    let band = (cfg.left_deadzone as f32 / 32767.0).clamp(0.0, 1.0) * stick_r;
    painter.with_clip_rect(Rect::from_center_size(lc, Vec2::splat(stick_r * 2.0))).rect_filled(Rect::from_center_size(lc, Vec2::new(band * 2.0, stick_r * 2.0)), 0.0, ZONE);
    let dot = lc + Vec2::new(state.lx, -state.ly) * stick_r * 0.78;
    painter.circle_filled(dot, 17.0 * k, if state.left_click { LIT } else { Color32::from_rgb(70, 82, 112) });
    painter.text(lc + Vec2::new(0.0, -stick_r - 12.0 * k), Align2::CENTER_CENTER, "Steer", font(12.0), theme::DIM);

    // Right stick (steers too when both sticks are on).
    let rc = at(350.0, 228.0);
    let r_r = 38.0 * k;
    painter.circle_filled(rc, r_r, WELL);
    if !cfg.single_stick_steering {
        let band = (cfg.right_deadzone as f32 / 32767.0).clamp(0.0, 1.0) * r_r;
        painter.with_clip_rect(Rect::from_center_size(rc, Vec2::splat(r_r * 2.0))).rect_filled(Rect::from_center_size(rc, Vec2::new(band * 2.0, r_r * 2.0)), 0.0, ZONE);
    }
    let rdot = rc + Vec2::new(state.rx, -state.ry) * r_r * 0.78;
    painter.circle_filled(rdot, 15.0 * k, if state.right_click { LIT } else { Color32::from_rgb(70, 82, 112) });
    painter.text(rc + Vec2::new(0.0, r_r + 12.0 * k), Align2::CENTER_CENTER, if cfg.single_stick_steering { "not used" } else { "Steer" }, font(12.0), theme::DIM);

    // D-pad: the menu.
    let dc = at(235.0, 228.0);
    let arm = |dx: f32, dy: f32, lit: bool| {
        let r = Rect::from_center_size(dc + Vec2::new(dx, dy) * 22.0 * k, Vec2::new(if dx == 0.0 { 20.0 } else { 24.0 }, if dy == 0.0 { 20.0 } else { 24.0 }) * k);
        painter.rect_filled(r, 4.0 * k, part(lit));
    };
    painter.rect_filled(Rect::from_center_size(dc, Vec2::splat(22.0 * k)), 0.0, PART);
    arm(0.0, -1.0, state.up);
    arm(0.0, 1.0, state.down);
    arm(-1.0, 0.0, state.left);
    arm(1.0, 0.0, state.right);
    painter.text(dc + Vec2::new(0.0, 52.0 * k), Align2::CENTER_CENTER, "Menu", font(12.0), theme::DIM);

    // Face buttons. A confirms, B goes back, X shifts up, Y shifts down.
    let fc = at(440.0, 150.0);
    for (dx, dy, lit, letter) in [(0.0, -1.0, state.y, "Y"), (0.0, 1.0, state.a, "A"), (-1.0, 0.0, state.x, "X"), (1.0, 0.0, state.b, "B")] {
        let c = fc + Vec2::new(dx, dy) * 30.0 * k;
        painter.circle_filled(c, 15.0 * k, part(lit));
        painter.text(c, Align2::CENTER_CENTER, letter, font(13.0), if lit { Color32::from_rgb(10, 14, 24) } else { theme::TEXT });
    }
    painter.text(fc + Vec2::new(24.0 * k, -30.0 * k), Align2::LEFT_CENTER, "Shift down", font(11.0), theme::DIM);
    painter.text(fc + Vec2::new(-52.0 * k, 0.0), Align2::RIGHT_CENTER, "Shift up", font(11.0), theme::DIM);
    painter.text(fc + Vec2::new(52.0 * k, 0.0), Align2::LEFT_CENTER, "Back", font(11.0), theme::DIM);
    painter.text(fc + Vec2::new(24.0 * k, 30.0 * k), Align2::LEFT_CENTER, "Confirm", font(11.0), theme::DIM);

    // Back and Start.
    for (x, lit, text) in [(255.0, state.back, "Back"), (315.0, state.start, "Start")] {
        let r = Rect::from_center_size(at(x, 140.0), Vec2::new(46.0, 22.0) * k);
        painter.rect_filled(r, 11.0 * k, part(lit));
        painter.text(r.center(), Align2::CENTER_CENTER, text, font(11.0), if lit { Color32::from_rgb(10, 14, 24) } else { theme::TEXT });
    }
}
