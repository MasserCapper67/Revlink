//! Shared motion for the main-screen layers (cards, online): a wheel that
//! glides with a critically damped spring, and a pop-in ease.

use eframe::egui;

/// A value that follows a target like a spring that does not rebound.
#[derive(Default)]
pub struct Spring {
    pos: f32,
    vel: f32,
}

impl Spring {
    pub fn snap(&mut self, to: f32) {
        self.pos = to;
        self.vel = 0.0;
    }

    /// Moves toward `target` for this frame and returns the position.
    pub fn update(&mut self, ctx: &egui::Context, target: f32) -> f32 {
        let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.05);
        let steps = 4;
        for _ in 0..steps {
            let h = dt / steps as f32;
            let accel = 520.0 * (target - self.pos) - 46.0 * self.vel;
            self.vel += accel * h;
            self.pos += self.vel * h;
        }
        if (target - self.pos).abs() < 0.0005 && self.vel.abs() < 0.005 {
            self.snap(target);
        } else {
            ctx.request_repaint();
        }
        self.pos
    }
}

/// 0 to 1, fast at first and easing into place with no rebound.
pub fn settle(t: f32) -> f32 {
    if t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        1.0 - (-9.0 * t).exp() * (1.0 + 9.0 * t)
    }
}
