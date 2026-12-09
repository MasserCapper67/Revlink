//! The wheel page of the Input tab: the devices found, a live picture of the
//! wheel, pedals and buttons, and "learn" buttons that take the next thing
//! the player moves or presses.

use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};
use crate::input_ui::input_of;
use revlink_core::input::WheelConfig;
use revlink_wmhook::wheel;

const PART: Color32 = Color32::from_rgb(38, 44, 60);
const LIT: Color32 = Color32::from_rgb(120, 200, 255);
/// The axis names of the first six axes.
const SLOTS: [&str; 6] = ["X", "Y", "Z", "RZ", "S0", "S1"];

/// What the next movement or press is waiting to be assigned to.
#[derive(Clone, PartialEq)]
pub enum Learn {
    Accel(Vec<u32>),
    Brake(Vec<u32>),
    Button(&'static str, Vec<bool>),
    /// A gear button (0 = first gear) of the gearbox device.
    Gear(usize, Vec<bool>),
}

pub fn button_values(w: &mut WheelConfig) -> Vec<(&'static str, u8)> {
    button_fields(w).into_iter().map(|(l, v)| (l, *v)).collect()
}

pub fn set_button_values(w: &mut WheelConfig, values: &[(&'static str, u8)]) {
    for ((_, field), (_, value)) in button_fields(w).into_iter().zip(values) {
        *field = *value;
    }
}

fn button_fields(w: &mut WheelConfig) -> [(&'static str, &mut u8); 9] {
    [
        ("Start", &mut w.start),
        ("Back / view", &mut w.view_change),
        ("Menu up", &mut w.up),
        ("Menu down", &mut w.down),
        ("Menu left", &mut w.left),
        ("Menu right", &mut w.right),
        ("Shift down", &mut w.shift_down),
        ("Shift up", &mut w.shift_up),
        ("Rival cars (Wangan)", &mut w.intrusion),
    ]
}

/// The wheel: spokes turned by the steering, with the pedals beside it.
fn draw(ui: &mut egui::Ui, steer: f32, accel: f32, brake: f32, buttons: &[bool]) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(560.0, 190.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let centre = Pos2::new(rect.center().x, rect.center().y);
    let radius = 78.0;
    let angle = steer * 135f32.to_radians();
    painter.circle_stroke(centre, radius, Stroke::new(14.0, if steer.abs() > 0.02 { LIT } else { PART }));
    for k in 0..3 {
        let a = angle + std::f32::consts::FRAC_PI_2 * 0.0 + k as f32 * std::f32::consts::TAU / 3.0 + std::f32::consts::FRAC_PI_2;
        let end = centre + Vec2::angled(a) * (radius - 7.0);
        painter.line_segment([centre, end], Stroke::new(10.0, PART));
    }
    // The 12 o'clock mark, so the turn is easy to follow.
    let top = centre + Vec2::angled(angle - std::f32::consts::FRAC_PI_2) * radius;
    painter.circle_filled(top, 8.0, theme::GOLD);
    painter.circle_filled(centre, 16.0, PART);
    painter.text(centre, Align2::CENTER_CENTER, format!("{:+.0}%", steer * 100.0), FontId::proportional(12.0), theme::TEXT);
    for (x, name, value) in [(rect.left() + 50.0, "Brake", brake), (rect.right() - 90.0, "Accel", accel)] {
        let bar = Rect::from_min_size(Pos2::new(x, rect.top() + 10.0), Vec2::new(40.0, 140.0));
        painter.rect_filled(bar, 6.0, PART);
        let fill = Rect::from_min_max(Pos2::new(bar.left(), bar.bottom() - bar.height() * value.clamp(0.0, 1.0)), bar.right_bottom());
        painter.rect_filled(fill, 6.0, LIT);
        painter.text(Pos2::new(bar.center().x, bar.bottom() + 12.0), Align2::CENTER_CENTER, format!("{name} {:.0}%", value * 100.0), FontId::proportional(12.0), theme::TEXT);
    }
    let _ = buttons;
}

/// Two rows of lights for the buttons, numbered from 1; lit while pressed.
fn button_lights(ui: &mut egui::Ui, buttons: &[bool]) {
    let shown = buttons.len().min(32);
    if shown == 0 {
        return;
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(4.0);
        for (n, pressed) in buttons.iter().take(shown).enumerate() {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(26.0, 22.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 5.0, if *pressed { LIT } else { PART });
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("{}", n + 1), FontId::proportional(11.0), if *pressed { Color32::from_rgb(10, 14, 24) } else { theme::DIM });
        }
    });
}

impl crate::App {
    /// Reads the devices, finishes a pending "learn", and draws the page top.
    pub(crate) fn wheel_live(&mut self, ui: &mut egui::Ui) {
        self.joy.poll();
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        let config = wheel::Config::parse(&input_of(&mut self.cfg, &self.input_game).wheel.to_wangan_env());
        let devices: Vec<_> = self.joy.devs.iter().map(|d| d.as_device()).collect();
        let chosen = wheel::choose(&devices, &config);
        if self.joy.devs.is_empty() {
            ui.label(egui::RichText::new("No steering wheel or joystick found. Plug it in; it is picked up within a couple of seconds.").color(theme::GOLD));
            return;
        }
        // Pick the devices: automatic by default, or any of those found.
        {
            let w = &mut input_of(&mut self.cfg, &self.input_game).wheel;
            for (label, field, auto) in [("Wheel", &mut w.wheel_ids, chosen.map(|c| c.0)), ("Pedals", &mut w.pedals_ids, chosen.map(|c| c.1))] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    let auto_name = auto.map(|i| self.joy.devs[i].name.clone()).unwrap_or_default();
                    let shown = if field.trim().is_empty() { format!("Automatic: {auto_name}") } else { self.joy.devs.iter().find(|d| d.ids() == field.trim()).map_or(format!("{} (not plugged in)", field), |d| d.label()) };
                    egui::ComboBox::from_id_salt(label).width(440.0).selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(field, String::new(), format!("Automatic: {auto_name}"));
                        for d in &self.joy.devs {
                            ui.selectable_value(field, d.ids(), d.label());
                        }
                    });
                });
            }
        }
        let config = wheel::Config::parse(&input_of(&mut self.cfg, &self.input_game).wheel.to_wangan_env());
        let Some((wi, pi)) = wheel::choose(&devices, &config) else { return };
        let (wheel_dev, pedal_dev) = (&self.joy.devs[wi], &self.joy.devs[pi]);
        let at = |d: &crate::joy::Dev, n: usize| d.axes.get(n).copied().unwrap_or(32768);
        let steer = wheel::steer(at(wheel_dev, 0), config.reverse_steer);
        let accel = wheel::pedal(at(pedal_dev, config.accel), config.reverse_accel);
        let brake = wheel::pedal(at(pedal_dev, config.brake), config.reverse_brake);
        ui.add_space(6.0);
        ui.vertical_centered(|ui| draw(ui, steer, accel, brake, &wheel_dev.buttons));
        ui.vertical_centered(|ui| button_lights(ui, &wheel_dev.buttons));
        ui.vertical_centered(|ui| {
            ui.label(format!("The game sees: steering {:+.0}%   accelerator {:.0}%   brake {:.0}%", steer * 100.0, accel * 100.0, brake * 100.0));
        });
        // A pending "learn": the next thing moved or pressed is taken.
        let (wheel_buttons, pedal_axes) = (wheel_dev.buttons.clone(), pedal_dev.axes.clone());
        let input = input_of(&mut self.cfg, &self.input_game);
        let w = &mut input.wheel;
        match self.learn.clone() {
            Some(Learn::Accel(base)) | Some(Learn::Brake(base)) => {
                let accel_wanted = matches!(self.learn, Some(Learn::Accel(_)));
                let moved = (0..pedal_axes.len().min(6)).filter_map(|n| base.get(n).map(|&b| (n, b, pedal_axes[n]))).max_by_key(|&(_, b, v)| b.abs_diff(v));
                if let Some((n, rest, value)) = moved.filter(|&(_, b, v)| b.abs_diff(v) > 30000) {
                    let (axis, reversed) = if accel_wanted { (&mut w.accel_axis, &mut w.reverse_accel) } else { (&mut w.brake_axis, &mut w.reverse_brake) };
                    *axis = SLOTS[n].to_owned();
                    // A pedal that rests high and drops when pressed is reversed.
                    *reversed = rest > value;
                    self.learn = None;
                }
            }
            Some(Learn::Button(name, base)) => {
                let new = wheel_buttons.iter().enumerate().take(32).find(|(n, p)| **p && !base.get(*n).copied().unwrap_or(false)).map(|(n, _)| n as u8 + 1);
                if let Some(number) = new {
                    for (label, field) in button_fields(w) {
                        if label == name {
                            *field = number;
                        }
                    }
                    for (label, binding) in input.arcade.fields_mut() {
                        if label == name {
                            binding.button = number;
                        }
                    }
                    self.learn = None;
                }
            }
            Some(Learn::Gear(..)) | None => {}
        }
        if let Some(l) = &self.learn {
            let what = match l {
                Learn::Accel(_) => "Press the accelerator pedal all the way down…".to_owned(),
                Learn::Brake(_) => "Press the brake pedal all the way down…".to_owned(),
                Learn::Gear(..) => String::new(),
                Learn::Button(name, _) => format!("Press the wheel button for “{name}”…"),
            };
            ui.vertical_centered(|ui| ui.label(egui::RichText::new(what).color(theme::GOLD)));
        }
    }

    /// The accelerator and brake rows: axis, "reversed", and a learn button.
    pub(crate) fn learn_pedals_row(&mut self, ui: &mut egui::Ui) {
        let axes = self.joy.devs.iter().map(|d| d.as_device()).collect::<Vec<_>>();
        let config = wheel::Config::parse(&input_of(&mut self.cfg, &self.input_game).wheel.to_wangan_env());
        let base = wheel::choose(&axes, &config).map(|(_, p)| self.joy.devs[p].axes.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            if ui.button("Detect accelerator").clicked() {
                self.learn = Some(Learn::Accel(base.clone()));
            }
            if ui.button("Detect brake").clicked() {
                self.learn = Some(Learn::Brake(base));
            }
        });
    }

    pub(crate) fn learn_button(&mut self, ui: &mut egui::Ui, name: &'static str) {
        if ui.small_button("Learn").on_hover_text("Press the button on the wheel").clicked() {
            let config = wheel::Config::parse(&input_of(&mut self.cfg, &self.input_game).wheel.to_wangan_env());
            let devices: Vec<_> = self.joy.devs.iter().map(|d| d.as_device()).collect();
            let base = wheel::choose(&devices, &config).map(|(w, _)| self.joy.devs[w].buttons.clone()).unwrap_or_default();
            self.learn = Some(Learn::Button(name, base));
        }
    }
}

/// The six gates of an H-pattern gearbox, the engaged one lit.
fn draw_gates(ui: &mut egui::Ui, gear: u8) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(300.0, 120.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    for g in 1..=6u8 {
        let col = (g as f32 - 1.0).div_euclid(2.0);
        let top = g % 2 == 1;
        let centre = Pos2::new(rect.left() + 50.0 + col * 100.0, rect.top() + if top { 25.0 } else { 95.0 });
        painter.line_segment([Pos2::new(centre.x, rect.top() + 25.0), Pos2::new(centre.x, rect.top() + 95.0)], Stroke::new(3.0, PART));
        painter.circle_filled(centre, 18.0, if gear == g { LIT } else { PART });
        painter.text(centre, Align2::CENTER_CENTER, format!("{g}"), FontId::proportional(16.0), if gear == g { Color32::from_rgb(10, 14, 24) } else { theme::TEXT });
    }
    painter.line_segment([Pos2::new(rect.left() + 50.0, rect.center().y), Pos2::new(rect.left() + 250.0, rect.center().y)], Stroke::new(3.0, PART));
}

impl crate::App {
    /// The gearbox page: pick the device, see the gear, learn the six gears.
    pub(crate) fn gearbox_page(&mut self, ui: &mut egui::Ui) {
        self.joy.poll();
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        ui.label("A separate H-pattern gearbox: pick it, then Learn each gear by putting the lever in it. With none chosen, the paddles (or Q / E) shift one gear at a time.");
        ui.add_space(6.0);
        let config = wheel::Config::parse(&input_of(&mut self.cfg, &self.input_game).wheel.to_wangan_env());
        {
            let field = &mut input_of(&mut self.cfg, &self.input_game).wheel.shifter_ids;
            let shown = if field.trim().is_empty() { "None".to_owned() } else { self.joy.devs.iter().find(|d| d.ids() == field.trim()).map_or(format!("{field} (not plugged in)"), |d| d.label()) };
            ui.horizontal(|ui| {
                ui.label("Gearbox");
                egui::ComboBox::from_id_salt("gearbox").width(440.0).selected_text(shown).show_ui(ui, |ui| {
                    ui.selectable_value(field, String::new(), "None");
                    for d in &self.joy.devs {
                        ui.selectable_value(field, d.ids(), d.label());
                    }
                });
            });
        }
        let devices: Vec<_> = self.joy.devs.iter().map(|d| d.as_device()).collect();
        let config = wheel::Config { shifter: wheel::Config::parse(&input_of(&mut self.cfg, &self.input_game).wheel.to_wangan_env()).shifter, ..config };
        let Some(at) = wheel::choose_shifter(&devices, &config) else {
            if input_of(&mut self.cfg, &self.input_game).wheel.shifter_ids.trim().is_empty() {
                ui.add_space(6.0);
                ui.weak("No gearbox chosen.");
            }
            return;
        };
        let buttons = self.joy.devs[at].buttons.clone();
        let raw = wheel::Raw { axes: [0; 6], buttons: buttons.iter().take(32).enumerate().fold(0, |m, (n, p)| m | (*p as u32) << n) };
        let gear = wheel::h_gear(&config, &raw);
        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            draw_gates(ui, gear);
            ui.label(if gear == 0 { "Neutral".to_owned() } else { format!("Gear {gear}") });
        });
        ui.vertical_centered(|ui| button_lights(ui, &buttons));
        // A pending learn takes the next button pressed on the gearbox.
        if let Some(Learn::Gear(i, base)) = self.learn.clone() {
            if let Some(n) = buttons.iter().enumerate().take(32).find(|(n, p)| **p && !base.get(*n).copied().unwrap_or(false)).map(|(n, _)| n as u8 + 1) {
                input_of(&mut self.cfg, &self.input_game).wheel.gears[i] = n;
                self.learn = None;
            } else {
                ui.vertical_centered(|ui| ui.label(egui::RichText::new(format!("Put the lever in gear {} …", i + 1)).color(theme::GOLD)));
            }
        }
        ui.add_space(6.0);
        egui::Grid::new("gear_buttons").num_columns(6).show(ui, |ui| {
            for i in 0..6 {
                ui.label(format!("Gear {}", i + 1));
                ui.add(egui::DragValue::new(&mut input_of(&mut self.cfg, &self.input_game).wheel.gears[i]).range(0..=32));
                if ui.small_button("Learn").on_hover_text("Put the lever in this gear").clicked() {
                    self.learn = Some(Learn::Gear(i, buttons.clone()));
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    }
}
