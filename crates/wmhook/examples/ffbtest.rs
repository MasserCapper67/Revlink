//! Pushes the force feedback wheel gently one way, then the other, then
//! turns on the spring for a few seconds. `ffbtest [vvvv:pppp]`.
#[cfg(windows)]
fn main() {
    use std::io::Write;
    let mut out = std::fs::File::create(std::env::var("FFBTEST_OUT").unwrap_or_else(|_| "ffbtest.out".into())).unwrap();
    let want = std::env::args().nth(1).and_then(|a| {
        let (v, p) = a.split_once(':')?;
        Some((u16::from_str_radix(v, 16).ok()?, u16::from_str_radix(p, 16).ok()?))
    });
    let mut wheel = match wmhook::dinput_ffb::Wheel::open(want) {
        Ok(w) => w,
        Err(e) => {
            let _ = writeln!(out, "open: {e}");
            return;
        }
    };
    let _ = writeln!(out, "opened {:04x}:{:04x}", wheel.name_ids.0, wheel.name_ids.1);
    let _ = out.flush();
    let step = |wheel: &mut wmhook::dinput_ffb::Wheel, push: f32, spring: f32, ms: u64| {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        let mut motion = wmhook::ffb::Motion::default();
        let out = wmhook::ffb::Output { push, spring, damper: 0.15, vibration: 0.0 };
        while std::time::Instant::now() < end {
            let position = wheel.position().unwrap_or(0.0);
            motion.step(position, 0.01);
            wheel.set(wmhook::ffb::torque(&out, position, &motion));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    if std::env::var("FFBTEST_MODE").is_ok_and(|m| m == "spring") {
        let _ = writeln!(out, "spring only");
        let end = std::time::Instant::now() + std::time::Duration::from_millis(15000);
        let mut motion = wmhook::ffb::Motion::default();
        let spring = wmhook::ffb::Output { spring: 0.3, damper: 0.15, ..Default::default() };
        let mut n = 0u32;
        while std::time::Instant::now() < end {
            let position = wheel.position();
            let p = position.unwrap_or(0.0);
            motion.step(p, 0.01);
            let force = wmhook::ffb::torque(&spring, p, &motion);
            wheel.set(force);
            if n % 50 == 0 {
                let _ = writeln!(out, "position {position:?} force {force:+.3}");
            }
            n += 1;
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = writeln!(out, "done");
        return;
    }
    let _ = writeln!(out, "push right");
    step(&mut wheel, 0.2, 0.0, 1000);
    step(&mut wheel, 0.0, 0.0, 800);
    let _ = writeln!(out, "push left");
    step(&mut wheel, -0.2, 0.0, 1000);
    step(&mut wheel, 0.0, 0.0, 800);
    let _ = writeln!(out, "spring");
    step(&mut wheel, 0.0, 0.4, 4000);
    let _ = writeln!(out, "done");
}
#[cfg(not(windows))]
fn main() {}
