//! Playing: solo, or online (two players for Initial D, up to four in a
//! drop-in room for Wangan Midnight).

use super::App;
use crate::theme;
use eframe::egui::{self, Color32};
use std::net::SocketAddr;
use std::sync::mpsc;
use revlink_core::config::Config;
use revlink_core::library::InstalledGame;
use revlink_core::runner::LaunchOptions;
use revlink_play::{game, online};
use revlink_proto::RoomInfo;

/// What the online layer asks: the fields behind the tiles.
#[derive(Clone)]
pub struct OnlineDialog {
    pub game: InstalledGame,
    pub host: bool,
    pub port: String,
    pub address: String,
    pub password: String,
    /// Room size when hosting a game that takes more than two (Wangan).
    pub players: u8,
}

impl OnlineDialog {
    pub fn new(game: InstalledGame, last_server: &str) -> OnlineDialog {
        OnlineDialog {
            game,
            host: true,
            port: revlink_core::DEFAULT_PORT.to_string(),
            players: 4,
            address: last_server.to_owned(),
            password: String::new(),
        }
    }
}

/// An online match in progress, from lobby to the end of the game.
pub struct Session {
    pub game_name: String,
    events: mpsc::Receiver<online::Event>,
    cancel: tokio::sync::mpsc::UnboundedSender<()>,
    pub log: Vec<String>,
    pub room: Option<RoomInfo>,
    pub seat: Option<u8>,
    pub ended: Option<String>,
    /// For hosts: the port the other player connects to.
    pub share: Option<String>,
    _server: Option<tokio::task::JoinHandle<()>>,
}

impl Session {
    /// Asks the match to end (the game is stopped, the lobby left).
    pub fn stop(&self) {
        let _ = self.cancel.send(());
    }

    /// Where the match is: 0 connecting, 1 in a room, 2 both seats full,
    /// 3 the game runs.
    pub fn step(&self) -> usize {
        if self.seat.is_some() {
            3
        } else if self.room.as_ref().is_some_and(|r| r.members.len() >= 2) {
            2
        } else if self.room.is_some() {
            1
        } else {
            0
        }
    }

    /// A session with nothing behind it, for screenshots of the waiting room.
    pub fn demo(game_name: &str) -> Session {
        let (_, events) = mpsc::channel();
        let (cancel, _) = tokio::sync::mpsc::unbounded_channel();
        let member = |client_id, nickname: &str, slot| revlink_proto::Member { client_id, nickname: nickname.to_owned(), slot, ready: false, endpoint: None };
        let room = RoomInfo { id: 1, name: "demo".into(), game_id: String::new(), game_name: game_name.into(), max_players: 2, has_password: false, host: 1, started: false, drop_in: false, key: 0, members: vec![member(1, "You", 0)] };
        Session { game_name: game_name.to_owned(), events, cancel, log: vec!["Waiting for the other player".into()], room: Some(room), seat: None, ended: None, share: Some("27480".into()), _server: None }
    }

    /// A drop-in room of four with three players in, for screenshots.
    pub fn demo_drop_in(game_name: &str) -> Session {
        let mut s = Session::demo(game_name);
        let member = |client_id, nickname: &str, slot| revlink_proto::Member { client_id, nickname: nickname.to_owned(), slot, ready: false, endpoint: None };
        if let Some(room) = s.room.as_mut() {
            room.max_players = 4;
            room.drop_in = true;
            room.started = true;
            room.members = vec![member(1, "You", 0), member(2, "Kei", 1), member(3, "Reina", 2)];
        }
        s.seat = Some(1);
        s.log = vec!["3 of 4 players in the room.".into()];
        s
    }
}

impl Drop for Session {
    /// Ends the match and closes the lobby server this session opened.
    fn drop(&mut self) {
        let _ = self.cancel.send(());
        if let Some(server) = &self._server {
            server.abort();
        }
    }
}

pub fn modal_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgb(20, 25, 36))
        .corner_radius(10)
        .inner_margin(26)
        .stroke(egui::Stroke::new(1.0, theme::with_alpha(Color32::WHITE, 30)))
}

/// Connecting, Waiting, Starting, Playing: the finished steps lit, the
/// current one pulsing.
pub fn steps(ui: &mut egui::Ui, current: usize, ended: bool) {
    const NAMES: [&str; 4] = ["Connecting", "Waiting for players", "Starting", "Playing"];
    let time = ui.input(|i| i.time);
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::new(ui.available_width(), 44.0), egui::Sense::hover());
    let painter = ui.painter();
    let slot = rect.width() / NAMES.len() as f32;
    for (n, name) in NAMES.iter().enumerate() {
        let x = rect.left() + slot * (n as f32 + 0.5);
        let done = n < current || (n == current && ended);
        let now = n == current && !ended;
        let pulse = if now { 0.55 + 0.45 * ((time * 4.0).sin() as f32).abs() } else { 1.0 };
        let color = if done || now { theme::CYAN } else { theme::with_alpha(theme::DIM, 120) };
        if n > 0 {
            let lit = n <= current;
            painter.line_segment(
                [egui::Pos2::new(x - slot + 12.0, rect.top() + 9.0), egui::Pos2::new(x - 12.0, rect.top() + 9.0)],
                egui::Stroke::new(2.0, if lit { theme::with_alpha(theme::CYAN, 160) } else { theme::with_alpha(theme::DIM, 70) }),
            );
        }
        painter.circle_filled(egui::Pos2::new(x, rect.top() + 9.0), 7.0, theme::with_alpha(color, (255.0 * pulse) as u8));
        painter.text(egui::Pos2::new(x, rect.top() + 28.0), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(13.0), if now || done { theme::TEXT } else { theme::DIM });
    }
}

impl App {
    /// Options for launching `game_id`: its input settings (its own, or the
    /// general ones) and any developer overrides.
    fn launch_options(&self, game_id: &str) -> LaunchOptions {
        LaunchOptions {
            input: self.cfg.input_for(game_id),
            display: self.cfg.display.clone(),
            ..LaunchOptions::from_env()
        }
    }

    /// Whether a game or an online match is in progress.
    pub fn busy(&self) -> bool {
        self.running.is_some() || self.session.as_ref().is_some_and(|s| s.ended.is_none())
    }

    /// Starts `game` for one player.
    pub fn launch_solo(&mut self, game: &InstalledGame) {
        let Some(info) = revlink_core::games::get(&game.id) else { return };
        let name = info.display_name().to_owned();
        match game::start(game, info, &self.launch_options(&game.id)) {
            Ok(running) => {
                self.status = format!("Started {name}. Log: {}", running.log.display());
                self.running = Some(running);
            }
            Err(e) => self.status = format!("Could not start {name}: {e}"),
        }
    }

    /// Notices when the running game has exited.
    pub fn poll_game(&mut self, ctx: &egui::Context) {
        let Some(running) = &mut self.running else { return };
        if !running.exited() {
            return ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let (id, status) = (running.game_id.clone(), running.status());
        let name = self.game_name(&id);
        self.running = None;
        self.status = match status {
            Some(s) if s.success() => format!("{name} exited."),
            Some(s) => format!("{name} stopped ({s}). See the log in the data folder for details."),
            None => format!("{name} ended."),
        };
    }

    pub fn start_online(&mut self, ctx: &egui::Context, dialog: &OnlineDialog) -> Result<Session, String> {
        // An ended match may still hold its lobby port; release it first.
        self.session = None;
        let info = revlink_core::games::get(&dialog.game.id).ok_or("This game is not in the game list.")?;
        let game_name = info.display_name().to_owned();
        let password = Some(dialog.password.clone()).filter(|p| !p.is_empty());
        let (server, role, handle, share) = if dialog.host {
            let port: u16 = dialog.port.trim().parse().map_err(|_| "The port must be a number from 1 to 65535.")?;
            let bind = SocketAddr::from(([0, 0, 0, 0], port));
            let (addr, handle) = self
                ._rt
                .block_on(online::host_server(bind, format!("{}'s match", self.cfg.nickname), password.clone()))
                .map_err(|e| format!("Could not open port {port}: {e}"))?;
            let share = Some(addr.port().to_string());
            (
                format!("127.0.0.1:{}", addr.port()),
                online::Role::Host { room_name: format!("{}'s match", self.cfg.nickname) },
                Some(handle),
                share,
            )
        } else {
            let address = dialog.address.trim().to_owned();
            if address.is_empty() {
                return Err("Enter the host's address.".to_owned());
            }
            (address, online::Role::Join { room: None }, None, None)
        };
        let params = online::Params {
            server,
            nickname: self.cfg.nickname.clone(),
            password,
            game_id: dialog.game.id.clone(),
            game_name: game_name.clone(),
            role,
            max_players: dialog.players,
            drop_in: online::drop_in_game(info),
            cabinet_link: online::cabinet_link_game(info),
            force_relay: self.force_relay,
        };
        let launcher: online::Launcher = {
            let (installed, input, display) = (dialog.game.clone(), self.cfg.input_for(&dialog.game.id), self.cfg.display.clone());
            Box::new(move |options| game::start(&installed, info, &LaunchOptions { input: input.clone(), display: display.clone(), ..options }))
        };
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let (cancel, cancel_rx) = tokio::sync::mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = mpsc::channel();
        let ctx = ctx.clone();
        self._rt.spawn(online::run(params, launcher, events_tx, cancel_rx));
        self._rt.spawn(async move {
            while let Some(event) = events_rx.recv().await {
                let _ = ui_tx.send(event);
                ctx.request_repaint();
            }
        });
        Ok(Session { game_name, events: ui_rx, cancel, log: Vec::new(), room: None, seat: None, ended: None, share, _server: handle })
    }

    /// Takes in what the running session reports. The screen for it is the
    /// online layer (`online_ui.rs`).
    pub fn poll_session(&mut self, ctx: &egui::Context) {
        let Some(s) = &mut self.session else { return };
        while let Ok(event) = s.events.try_recv() {
            match event {
                online::Event::Status(text) => s.log.push(text),
                online::Event::Room(room) => s.room = Some(room),
                online::Event::Started { seat } => s.seat = Some(seat),
                online::Event::Ended(reason) => {
                    s.log.push(reason.clone());
                    s.ended = Some(reason);
                }
            }
        }
        if let Some(reason) = &s.ended
            && self.status != *reason
        {
            self.status = reason.clone();
        }
        if s.ended.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

    /// Opens the online window for `game`.
    pub fn open_online(&mut self, game: InstalledGame) {
        let last = self.cfg.last_server.clone().unwrap_or_default();
        let last = if last.starts_with("127.0.0.1") { String::new() } else { last };
        self.online_dialog = Some(OnlineDialog::new(game, &last));
        self.bp.layer = crate::bigpicture::Layer::Online;
        self.bp.zone = crate::bigpicture::Zone::Online;
        self.bp.online_tile = 0;
        self.bp.online_error.clear();
    }

    /// Where exported cards go by default.
    pub fn default_export_dir() -> String {
        Config::data_dir().map(|d| d.join("exports").display().to_string()).unwrap_or_default()
    }
}
