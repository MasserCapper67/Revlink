//! The Input tab: keyboard, controller or wheel.

use super::App;
use eframe::egui;
use revlink_core::config::Config;
use revlink_core::input::{self, Binding, GameControls, InputConfig, AXES, Device};

/// The controls being edited: the selected game's own (made on first use).
/// With no game selected, the older general ones, which are only a seed.
pub(crate) fn input_of<'a>(cfg: &'a mut Config, game: &Option<String>) -> &'a mut InputConfig {
    match game {
        Some(id) => cfg.game_input_mut(id),
        None => &mut cfg.input,
    }
}

/// Which keyboard binding is waiting for a key press.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rebinding {
    Up,
    Down,
    Left,
    Right,
    Accel,
    Brake,
    SteerLeft,
    SteerRight,
    Start,
    Back,
    Intrusion,
    ShiftDown,
    ShiftUp,
    /// Key of the arcade control at this position of `ArcadeConfig::fields_mut`.
    Arcade(u8),
    /// Pad button of the arcade control at this position.
    ArcadePad(u8),
}

/// The Windows virtual-key code of a pressed key, for the keys a player may bind.
fn vk_of(key: egui::Key) -> Option<u8> {
    use egui::Key::*;
    Some(match key {
        ArrowLeft => 0x25,
        ArrowUp => 0x26,
        ArrowRight => 0x27,
        ArrowDown => 0x28,
        Space => 0x20,
        Enter => 0x0D,
        Tab => 0x09,
        PageUp => 0x21,
        PageDown => 0x22,
        Home => 0x24,
        End => 0x23,
        Comma => 0xBC,
        Period => 0xBE,
        other => return input::virtual_key(other.name()),
    })
}

impl App {
    /// What the selected game reads.
    fn controls(&self) -> GameControls {
        GameControls::of(self.input_game.as_deref().unwrap_or_default())
    }

    pub fn input_tab(&mut self, ui: &mut egui::Ui) {
        let before = (self.cfg.input.clone(), self.cfg.game_input.clone());
        let shown = self.input_game.clone();
        if self.installed.is_empty() {
            self.rebinding = None;
            self.learn = None;
            ui.label("No game found yet. Add a games folder in Settings; each game's controls are set here once it is found.");
            return;
        }
        // Every game has its own controls; one is always selected.
        if self.input_game.as_ref().is_none_or(|id| !self.installed.iter().any(|g| &g.id == id)) {
            self.input_game = self.installed.first().map(|g| g.id.clone());
        }
        self.capture_rebinding(ui);
        ui.horizontal_wrapped(|ui| {
            ui.label("Controls for");
            let games: Vec<(String, String)> = self.installed.iter().map(|g| (g.id.clone(), self.game_name(&g.id))).collect();
            for (id, name) in games {
                ui.selectable_value(&mut self.input_game, Some(id), name);
            }
        });
        if self.input_game != shown {
            // A pending key or button belongs to the controls it was started in.
            self.rebinding = None;
            self.learn = None;
            self.wheel_page = 0;
        }
        ui.separator();
        let device_before = input_of(&mut self.cfg, &self.input_game).device;
        ui.horizontal(|ui| {
            ui.label("Play with");
            for device in Device::ALL {
                ui.selectable_value(&mut input_of(&mut self.cfg, &self.input_game).device, device, device.label());
            }
        });
        ui.separator();
        let device = input_of(&mut self.cfg, &self.input_game).device;
        if device != device_before {
            // A pending key or button belongs to the device it was started for.
            self.rebinding = None;
            self.learn = None;
        }
        let caps = self.controls();
        egui::ScrollArea::vertical().show(ui, |ui| {
            match device {
                Device::Controller => self.controller_settings(ui),
                Device::Wheel => self.wheel_settings(ui),
                Device::Keyboard => self.keyboard_settings(ui),
            }
            if caps.arcade {
                self.arcade_settings(ui, device);
            }
        });
        if (self.cfg.input.clone(), self.cfg.game_input.clone()) != before {
            self.input_dirty = true;
        }
    }

    /// The cabinet's own controls: a key and, with a wheel or a pad, a
    /// button each.
    fn arcade_settings(&mut self, ui: &mut egui::Ui, device: Device) {
        let wheel = device == Device::Wheel;
        let pad = device == Device::Controller;
        ui.add_space(10.0);
        ui.separator();
        ui.heading("Cabinet controls");
        ui.weak(if wheel {
            "Each works from its key and from a wheel button (0 = no button). Learn takes the next button you press. The calibration screen asks for the handle up and down."
        } else if pad {
            "Each works from its key and from a pad button. Learn takes the next pad button you press (Escape cancels). The calibration screen asks for the handle up and down (the left stick or these)."
        } else {
            "Each works from its key, whichever device you play with."
        });
        // Learning a pad button: the first one held now.
        if let Some(Rebinding::ArcadePad(i)) = self.rebinding
            && let Some(button) = self.pad.learnt()
        {
            if let Some((_, binding)) = input_of(&mut self.cfg, &self.input_game).arcade.fields_mut().into_iter().nth(i as usize) {
                binding.pad = Some(button);
            }
            self.rebinding = None;
        }
        let pads = input_of(&mut self.cfg, &self.input_game).arcade.pads();
        ui.add_space(4.0);
        let mut edited: Vec<(&'static str, Binding)> = input_of(&mut self.cfg, &self.input_game).arcade.fields_mut().into_iter().map(|(l, b)| (l, *b)).collect();
        egui::Grid::new("arcade_controls").num_columns(if wheel || pad { 5 } else { 3 }).spacing([16.0, 6.0]).show(ui, |ui| {
            for (i, (label, binding)) in edited.iter_mut().enumerate() {
                ui.label(*label);
                let target = Rebinding::Arcade(i as u8);
                let text = if self.rebinding == Some(target) { "Press a key…".to_owned() } else if binding.key == 0 { "—".to_owned() } else { input::key_name(binding.key) };
                if ui.add_sized([110.0, 24.0], egui::Button::new(text)).clicked() {
                    self.rebinding = Some(target);
                }
                if ui.small_button("Clear").on_hover_text("No key for this control").clicked() {
                    binding.key = 0;
                }
                if pad {
                    let mut chosen = pads[i];
                    egui::ComboBox::from_id_salt(("arcade_pad", i)).width(130.0).selected_text(chosen.label()).show_ui(ui, |ui| {
                        for b in revlink_core::input::PadButton::ALL {
                            ui.selectable_value(&mut chosen, b, b.label());
                        }
                    });
                    if chosen != pads[i] {
                        binding.pad = Some(chosen);
                    }
                    let target = Rebinding::ArcadePad(i as u8);
                    let text = if self.rebinding == Some(target) { "Press a pad button…" } else { "Learn" };
                    if ui.button(text).clicked() {
                        self.rebinding = Some(target);
                        self.pad.start_learning();
                    }
                }
                if wheel {
                    ui.add(egui::DragValue::new(&mut binding.button).range(0..=128));
                    // Learning is read by the wheel and pedals page.
                    if self.wheel_page == 0 {
                        self.learn_button(ui, label);
                    }
                }
                ui.end_row();
            }
        });
        for ((_, field), (_, new)) in input_of(&mut self.cfg, &self.input_game).arcade.fields_mut().into_iter().zip(edited) {
            field.button = new.button;
            field.pad = new.pad;
            if new.key == 0 {
                field.key = 0;
            }
        }
        ui.add_space(4.0);
        if ui.button("Reset cabinet controls").clicked() {
            input_of(&mut self.cfg, &self.input_game).arcade = Default::default();
            self.rebinding = None;
        }
    }

    /// Saves input settings once an edit is finished (mouse released, text
    /// field left), not on every frame of a drag or keystroke. Called every
    /// frame, so a change is saved even after switching tabs.
    pub fn flush_input_settings(&mut self, ctx: &egui::Context) {
        if self.input_dirty && !ctx.input(|i| i.pointer.any_down()) && !ctx.egui_wants_keyboard_input() {
            self.input_dirty = false;
            self.save_config();
        }
    }

    fn controller_settings(&mut self, ui: &mut egui::Ui) {
        // The live picture of the pad. Pad events do not wake the window, so
        // keep drawing while this is open.
        self.pad.poll();
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        match self.pad.message() {
            Some(text) => {
                ui.label(egui::RichText::new(text).color(crate::theme::GOLD));
            }
            None => {
                ui.label(egui::RichText::new(format!("{}  (the pad that last sent input)", self.pad.name.clone().unwrap_or_default())).color(crate::theme::DIM));
            }
        }
        ui.add_space(4.0);
        let cfg = input_of(&mut self.cfg, &self.input_game).controller.clone();
        ui.vertical_centered(|ui| crate::pad::draw(ui, &self.pad.state, &cfg));
        if !self.controls().steering_range {
            // F-Zero AX (Dolphin): the pad's own layout, no curves or dead
            // zones of ours.
            ui.weak("The game reads the first Xbox-style pad. Fixed: the left stick steers and tilts the handle, the right trigger accelerates, the left trigger brakes, Start starts, LB and RB are the paddles. The cabinet's controls below take a pad button and a key each.");
            return;
        }
        let s = &self.pad.state;
        let steer = cfg.steering((s.lx * 32767.0) as i32, (s.rx * 32767.0) as i32);
        ui.vertical_centered(|ui| {
            ui.label(format!(
                "The game sees: steering {:+.0}%   accelerator {:.0}%   brake {:.0}%",
                steer * 100.0,
                s.rt.clamp(0.0, 1.0) * 100.0,
                s.lt.clamp(0.0, 1.0) * 100.0
            ));
        });
        ui.weak("The game reads the first Xbox-style pad, always with this layout. The grey band in the stick is the dead zone: only left and right steer.");
        ui.add_space(8.0);
        let c = &mut input_of(&mut self.cfg, &self.input_game).controller;
        ui.checkbox(&mut c.single_stick_steering, "Steer with the left stick only")
            .on_hover_text("Off: both sticks are averaged.");
        ui.checkbox(&mut c.linear_steering, "Linear steering")
            .on_hover_text("Off: small stick movements steer gently and large ones steeply.");
        egui::Grid::new("pad_dz").num_columns(2).show(ui, |ui| {
            ui.label("Left stick dead zone");
            ui.add(egui::Slider::new(&mut c.left_deadzone, 0..=20000));
            ui.end_row();
            ui.label("Right stick dead zone");
            ui.add(egui::Slider::new(&mut c.right_deadzone, 0..=20000));
            ui.end_row();
        });
        ui.add_space(6.0);
        self.restrict_slider(ui);
    }

    fn restrict_slider(&mut self, ui: &mut egui::Ui) {
        if !self.controls().steering_range {
            return;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Steering range");
            ui.add(egui::Slider::new(&mut input_of(&mut self.cfg, &self.input_game).wheel_restrict, 50..=100).suffix("%"));
        })
        .response
        .on_hover_text("How far the wheel turns, as a share of the cabinet's range. 97 is what a real cabinet reports.");
    }

    fn wheel_settings(&mut self, ui: &mut egui::Ui) {
        let caps = self.controls();
        if caps.gearbox {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.wheel_page, 0, "Wheel and pedals");
                ui.selectable_value(&mut self.wheel_page, 1, "Gearbox");
            });
            ui.add_space(6.0);
        } else {
            self.wheel_page = 0;
        }
        if self.wheel_page == 1 {
            self.gearbox_page(ui);
            return;
        }
        ui.label("A steering wheel with pedals. Pick them below, or leave Automatic. Turn the wheel and press the pedals and buttons to see them move.");
        ui.add_space(6.0);
        self.wheel_live(ui);
        ui.add_space(6.0);
        self.learn_pedals_row(ui);
        ui.add_space(6.0);
        {
            let w = &mut input_of(&mut self.cfg, &self.input_game).wheel;
            egui::Grid::new("wheel_axes").num_columns(3).show(ui, |ui| {
                ui.label("Accelerator axis");
                egui::ComboBox::from_id_salt("accel_axis").selected_text(w.accel_axis.clone()).show_ui(ui, |ui| {
                    for a in AXES {
                        ui.selectable_value(&mut w.accel_axis, a.to_owned(), a);
                    }
                });
                ui.checkbox(&mut w.reverse_accel, "Reversed");
                ui.end_row();
                ui.label("Brake axis");
                egui::ComboBox::from_id_salt("brake_axis").selected_text(w.brake_axis.clone()).show_ui(ui, |ui| {
                    for a in AXES {
                        ui.selectable_value(&mut w.brake_axis, a.to_owned(), a);
                    }
                });
                ui.checkbox(&mut w.reverse_brake, "Reversed");
                ui.end_row();
            });
        }
        ui.add_space(6.0);
        ui.label("Buttons (the wheel's button number, 0 = not used). Learn takes the next button you press.");
        let mut values: Vec<(&'static str, u8)> = crate::wheel_ui::button_values(&mut input_of(&mut self.cfg, &self.input_game).wheel);
        egui::Grid::new("wheel_buttons").num_columns(6).show(ui, |ui| {
            let mut shown = 0;
            for (label, value) in values.iter_mut() {
                let wanted = match *label {
                    "Menu up" | "Menu down" | "Menu left" | "Menu right" => caps.menu,
                    "Back / view" => caps.back_view,
                    "Rival cars (Wangan)" => caps.rival_cars,
                    _ => true,
                };
                if !wanted {
                    continue;
                }
                ui.label(*label);
                ui.add(egui::DragValue::new(value).range(0..=128));
                self.learn_button(ui, label);
                shown += 1;
                if shown % 2 == 0 {
                    ui.end_row();
                }
            }
        });
        crate::wheel_ui::set_button_values(&mut input_of(&mut self.cfg, &self.input_game).wheel, &values);
        {
            let w = &mut input_of(&mut self.cfg, &self.input_game).wheel;
            ui.add_space(4.0);
            if caps.device_names {
            ui.collapsing("Device names (only if the wheel is not found by its ids)", |ui| {
                ui.label("The game matches these against the device name, case-insensitively; empty takes the first wheel. Initial D THE ARCADE on Linux fills empty names from the devices picked above.");
                egui::Grid::new("wheel_names").num_columns(2).show(ui, |ui| {
                    ui.label("Wheel");
                    ui.text_edit_singleline(&mut w.device_name);
                    ui.end_row();
                    ui.label("Pedals (if separate)");
                    ui.text_edit_singleline(&mut w.pedals_name);
                    ui.end_row();
                    ui.label("Shifter (if any)");
                    ui.text_edit_singleline(&mut w.shifter_name);
                    ui.end_row();
                });
            });
            }
            if caps.gearbox || caps.force_feedback {
            ui.add_space(4.0);
            ui.label("H-pattern gears (buttons for gears 1 to 6)");
            ui.horizontal(|ui| {
                for (i, g) in w.gears.iter_mut().enumerate() {
                    ui.label(format!("{}", i + 1));
                    ui.add(egui::DragValue::new(g).range(0..=128));
                }
            });
            ui.add_space(6.0);
            ui.checkbox(&mut w.force_feedback, "Force feedback");
            ui.weak("Wangan uses: hits (road force), centring spring, weight (damper) and vibration (rumble). Initial D uses all of these except the spring.");
            egui::Grid::new("wheel_ffb").num_columns(2).show(ui, |ui| {
                ui.label("Centring spring (Wangan)");
                ui.add(egui::Slider::new(&mut w.spring, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Road force / hits");
                ui.add(egui::Slider::new(&mut w.constant_force, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Rumble");
                ui.add(egui::Slider::new(&mut w.rumble, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Damper (weight)");
                ui.add(egui::Slider::new(&mut w.damper, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Base damper");
                ui.add(egui::Slider::new(&mut w.base_damper, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Centre dead band");
                ui.add(egui::Slider::new(&mut w.deadband, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Rumble length (ms)");
                ui.add(egui::DragValue::new(&mut w.rumble_ms).range(0..=10000));
                ui.end_row();
            });
            }
        }
        self.restrict_slider(ui);
    }

    /// A pending rebinding takes the next key pressed (Esc cancels).
    fn capture_rebinding(&mut self, ui: &mut egui::Ui) {
        if let Some(target) = self.rebinding {
            // A pad button is learnt from the pad (in `arcade_settings`);
            // only Escape cancels from the keyboard.
            if matches!(target, Rebinding::ArcadePad(_)) {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.rebinding = None;
                }
                return;
            }
            let pressed = ui.input(|i| i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, .. } => Some(*key),
                _ => None,
            }));
            if let Some(key) = pressed {
                if key == egui::Key::Escape {
                    self.rebinding = None;
                } else if let Some(vk) = vk_of(key) {
                    let input = input_of(&mut self.cfg, &self.input_game);
                    if let Rebinding::Arcade(i) = target {
                        if let Some((_, binding)) = input.arcade.fields_mut().into_iter().nth(i as usize) {
                            binding.key = vk;
                        }
                        self.rebinding = None;
                        return;
                    }
                    let k = &mut input.keyboard;
                    *match target {
                        Rebinding::Up => &mut k.up,
                        Rebinding::Down => &mut k.down,
                        Rebinding::Left => &mut k.left,
                        Rebinding::Right => &mut k.right,
                        Rebinding::Accel => &mut k.accel,
                        Rebinding::Brake => &mut k.brake,
                        Rebinding::SteerLeft => &mut k.steer_left,
                        Rebinding::SteerRight => &mut k.steer_right,
                        Rebinding::Start => &mut k.start,
                        Rebinding::Back => &mut k.back,
                        Rebinding::Intrusion => &mut k.intrusion,
                        Rebinding::ShiftDown => &mut k.shift_down,
                        Rebinding::ShiftUp => &mut k.shift_up,
                        Rebinding::Arcade(_) | Rebinding::ArcadePad(_) => unreachable!("handled above"),
                    } = vk;
                    self.rebinding = None;
                }
            }
        }
    }

    fn keyboard_settings(&mut self, ui: &mut egui::Ui) {
        ui.label("Keys for the first player. The game only sees them while its window is focused.");
        ui.add_space(6.0);
        let k = input_of(&mut self.cfg, &self.input_game).keyboard.clone();
        let caps = self.controls();
        let all: [(&str, Rebinding, u8); 13] = [
            ("Accelerate", Rebinding::Accel, k.accel),
            ("Brake", Rebinding::Brake, k.brake),
            ("Steer left", Rebinding::SteerLeft, k.steer_left),
            ("Steer right", Rebinding::SteerRight, k.steer_right),
            ("Shift down", Rebinding::ShiftDown, k.shift_down),
            ("Shift up", Rebinding::ShiftUp, k.shift_up),
            ("Menu up", Rebinding::Up, k.up),
            ("Menu down", Rebinding::Down, k.down),
            ("Menu left", Rebinding::Left, k.left),
            ("Menu right", Rebinding::Right, k.right),
            ("Start / confirm", Rebinding::Start, k.start),
            ("Back / change view", Rebinding::Back, k.back),
            ("Rival cars on / off (Wangan)", Rebinding::Intrusion, k.intrusion),
        ];
        let rows: Vec<(&str, Rebinding, u8)> = all
            .into_iter()
            .filter(|(_, target, _)| match target {
                Rebinding::Up | Rebinding::Down | Rebinding::Left | Rebinding::Right => caps.menu,
                Rebinding::Back => caps.back_view,
                Rebinding::Intrusion => caps.rival_cars,
                _ => true,
            })
            .collect();
        egui::Grid::new("keys").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            for (label, target, vk) in rows {
                ui.label(label);
                let waiting = self.rebinding == Some(target);
                let text = if waiting { "Press a key…".to_owned() } else { input::key_name(vk) };
                if ui.add_sized([120.0, 24.0], egui::Button::new(text)).clicked() {
                    self.rebinding = Some(target);
                }
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        if ui.button("Reset keys").clicked() {
            input_of(&mut self.cfg, &self.input_game).keyboard = Default::default();
            self.rebinding = None;
        }
        ui.add_space(6.0);
        if caps.arcade {
            ui.weak("Click a key, then press the new one (Esc cancels). The cabinet's own keys are below.");
            return;
        }
        ui.weak("Click a key, then press the new one (Esc cancels). Card scan is Enter, held for a few seconds; coin is F3, test F1, service F2. Wangan Midnight: shifting is sequential (each press of Shift up / down moves one gear, 1 to 6); on a pad, X is rival cars on / off, Y changes the view and the bumpers shift.");
    }
}
