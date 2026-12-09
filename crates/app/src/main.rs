mod art;
mod bigpicture;
mod cards_ui;
mod theme;
mod input_ui;
mod joy;
mod menu;
mod motion;
mod online_ui;
mod pad;
mod pick;
mod play_ui;
mod wheel_ui;
mod worker;

use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;
use revlink_core::config::Config;
use revlink_core::library::{self, InstalledGame};
use revlink_net::Path as NetPath;
use revlink_proto::{ClientId, ClientMsg, LeaveReason, RoomInfo, RoomSummary, ServerMsg};
use tokio::sync::mpsc::UnboundedSender;
use worker::{Command, Event};

fn main() -> eframe::Result {
    tracing_subscriber::fmt().init();
    let mut args = std::env::args().skip(1);
    let mut screenshot = None;
    let mut tab = Tab::Library;
    // The launcher is a big-picture screen: full screen by default, except on
    // Windows, where people expect a normal window (F11 toggles either way).
    let mut windowed = cfg!(windows);
    let mut open_online = false;
    let mut demo_room = false;
    let mut demo_drop_in = false;
    let mut demo_pad = false;
    let mut demo_confirm = false;
    let mut open_cards = false;
    let mut select_game = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // Developer aid: render a few frames, save a PNG and exit.
            "--screenshot" => screenshot = args.next().map(PathBuf::from),
            "--windowed" => windowed = true,
            "--fullscreen" => windowed = false,
            // Developer aid: open the Play online window at start.
            "--open-online" => open_online = true,
            "--demo-room" => demo_room = true,
            "--demo-room-wangan" => {
                demo_room = true;
                demo_drop_in = true;
            }
            "--demo-pad" => demo_pad = true,
            "--demo-confirm" => demo_confirm = true,
            // Developer aid: start with this game selected.
            "--select" => select_game = args.next(),
            "--tab" => {
                tab = match args.next().as_deref() {
                    Some("online") => Tab::Online,
                    Some("cards") => {
                        open_cards = true;
                        Tab::Library
                    }
                    Some("input") => Tab::Input,
                    Some("settings") => Tab::Settings,
                    _ => Tab::Library,
                }
            }
            other => {
                eprintln!("unknown argument {other}\nusage: revlink [--windowed|--fullscreen] [--tab library|cards|input|online|settings]");
                std::process::exit(2);
            }
        }
    }
    let fullscreen = !windowed && screenshot.is_none();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 720.0])
            .with_title("revlink")
            .with_fullscreen(fullscreen),
        ..Default::default()
    };
    eframe::run_native(
        "revlink",
        options,
        Box::new(move |cc| {
            let mut app = App::new(cc, tab, screenshot);
            app.fullscreen = fullscreen;
            if let Some(id) = &select_game
                && let Some(at) = app.playable().iter().position(|&i| &app.installed[i].id == id)
            {
                app.bp.selected = at;
            }
            if open_cards {
                app.open_cards();
            }
            app.pad.demo = demo_pad;
            if demo_confirm && let Some(root) = revlink_core::config::Config::data_dir() {
                // Preview only: the confirmation of deleting the first card, nothing is deleted.
                if let Some(c) = revlink_core::cards::list(&root, revlink_core::cards::Family::Idz, None).first() {
                    app.cards.confirm = Some((c.number.clone(), true, std::time::Instant::now() - std::time::Duration::from_secs(2)));
                }
            }
            if demo_pad {
                // Preview only: shown in memory, never saved.
                app.cfg.input.device = revlink_core::input::Device::Controller;
            }
            // The game picked with --select, else the first one that can be played.
            let online_game = app.playable().into_iter().find(|&i| select_game.as_deref().is_none_or(|id| app.installed[i].id == id));
            if open_online && let Some(i) = online_game {
                let game = app.installed[i].clone();
                app.open_online(game);
                if demo_room {
                    app.session = Some(if demo_drop_in {
                        play_ui::Session::demo_drop_in("Wangan Midnight Maximum Tune 6RR")
                    } else {
                        play_ui::Session::demo("Initial D: Arcade Stage Zero Ver.2")
                    });
                }
            }
            Ok(Box::new(app))
        }),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Library,
    Input,
    Online,
    Settings,
}

enum Conn {
    Offline,
    Connecting,
    Online { client_id: ClientId, server_name: String },
}

struct App {
    cfg: Config,
    cfg_path: Option<PathBuf>,
    installed: Vec<InstalledGame>,
    /// Shown in the footer: the outcome of the last action.
    status: String,
    tab: Tab,
    /// The game started alone from the library.
    running: Option<revlink_play::game::RunningGame>,
    /// An online match, from the lobby to the end of the game.
    session: Option<play_ui::Session>,
    online_dialog: Option<play_ui::OnlineDialog>,
    pad: pad::PadReader,
    joy: joy::Joy,
    learn: Option<wheel_ui::Learn>,
    wheel_page: u8,
    picker: pick::Picker,
    cards: cards_ui::CardsState,
    rebinding: Option<input_ui::Rebinding>,
    /// The game whose controls the Input tab edits; none edits the general ones.
    input_game: Option<String>,
    bp: bigpicture::BigPicture,
    menu: menu::MenuState,
    fullscreen: bool,
    /// Input settings changed and not saved yet.
    input_dirty: bool,

    _rt: tokio::runtime::Runtime,
    cmd: UnboundedSender<Command>,
    events: std::sync::mpsc::Receiver<Event>,
    conn: Conn,
    rooms: Vec<RoomSummary>,
    room: Option<RoomInfo>,
    chat: Vec<String>,
    paths: HashMap<ClientId, NetPath>,
    udp_registered: bool,
    force_relay: bool,

    server_addr: String,
    server_password: String,
    new_room_name: String,
    new_room_game: usize,
    new_room_max: u8,
    new_room_password: String,
    join_password: String,
    chat_input: String,
    game_dirs_text: String,

    screenshot: Option<PathBuf>,
    frames: u32,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, tab: Tab, screenshot: Option<PathBuf>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("the async runtime starts");
        theme::apply(&cc.egui_ctx);
        let (cmd, events) = worker::spawn(&rt, cc.egui_ctx.clone());

        let cfg_path = Config::default_path();
        let mut status = String::new();
        let cfg = match cfg_path.as_deref().map(Config::load) {
            Some(Ok(cfg)) => cfg,
            Some(Err(e)) => {
                status = format!("Settings could not be read, using defaults: {e}");
                Config::default()
            }
            None => Config::default(),
        };
        let mut app = App {
            server_addr: cfg.last_server.clone().or(cfg.servers.first().cloned()).unwrap_or_default(),
            game_dirs_text: cfg.game_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"),
            cfg,
            cfg_path,
            installed: Vec::new(),
            status,
            tab,
            running: None,
            session: None,
            online_dialog: None,
            pad: Default::default(),
            joy: Default::default(),
            learn: None,
            wheel_page: 0,
            picker: Default::default(),
            cards: Default::default(),
            rebinding: None,
            input_game: None,
            bp: Default::default(),
            menu: Default::default(),
            fullscreen: false,
            input_dirty: false,
            _rt: rt,
            cmd,
            events,
            conn: Conn::Offline,
            rooms: Vec::new(),
            room: None,
            chat: Vec::new(),
            paths: HashMap::new(),
            udp_registered: false,
            force_relay: false,
            server_password: String::new(),
            new_room_name: String::new(),
            new_room_game: 0,
            new_room_max: 4,
            new_room_password: String::new(),
            join_password: String::new(),
            chat_input: String::new(),
            screenshot,
            frames: 0,
        };
        // A warning from start-up (settings that could not be read) stays
        // in front of the scan result.
        let warning = std::mem::take(&mut app.status);
        app.reload_library();
        if !warning.is_empty() {
            app.status = format!("{warning} {}", app.status);
        }
        app
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    fn reload_library(&mut self) {
        // A package's own `games` folder is searched besides the settings.
        let roots = revlink_core::config::Bundled::near_launcher().game_dirs(&self.cfg.game_dirs);
        self.installed = library::scan(&roots);
        self.status = format!("Found {} installed games.", self.installed.len());
    }

    fn save_config(&mut self) {
        let Some(path) = &self.cfg_path else {
            self.status = "No settings folder is available on this system.".to_owned();
            return;
        };
        if let Err(e) = self.cfg.save(path) {
            self.status = format!("Settings were not saved: {e}");
        }
    }

    fn send(&self, msg: ClientMsg) {
        let _ = self.cmd.send(Command::Send(msg));
    }

    fn game_name(&self, id: &str) -> String {
        revlink_core::games::get(id).map(|g| g.display_name().to_owned()).unwrap_or(id.to_owned())
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Connected { client_id, server_name } => {
                    self.status = format!("Connected to {server_name}.");
                    self.conn = Conn::Online { client_id, server_name };
                    self.cfg.last_server = Some(self.server_addr.clone());
                    if !self.cfg.servers.contains(&self.server_addr) {
                        self.cfg.servers.push(self.server_addr.clone());
                    }
                    self.save_config();
                }
                Event::ConnectFailed(e) => {
                    self.conn = Conn::Offline;
                    self.status = e;
                }
                Event::Disconnected(reason) => {
                    self.conn = Conn::Offline;
                    self.room = None;
                    self.rooms.clear();
                    self.paths.clear();
                    self.status = format!("Offline: {reason}.");
                }
                Event::Tunnel { registered, paths } => {
                    self.udp_registered = registered;
                    self.paths = paths;
                }
                Event::Message(msg) => match msg {
                    ServerMsg::RoomList { rooms } => self.rooms = rooms,
                    ServerMsg::Room { room } => {
                        if self.room.as_ref().is_none_or(|r| r.id != room.id) {
                            self.chat.clear();
                            self.status = format!("Joined room {}.", room.name);
                        }
                        self.room = Some(room);
                    }
                    ServerMsg::LeftRoom { reason } => {
                        self.room = None;
                        self.paths.clear();
                        self.status = match reason {
                            LeaveReason::Left => "Left the room.".to_owned(),
                            LeaveReason::RoomClosed => "The host closed the room.".to_owned(),
                        };
                        self.send(ClientMsg::ListRooms);
                    }
                    ServerMsg::Chat { nickname, text, .. } => {
                        self.chat.push(format!("{nickname}: {text}"));
                        if self.chat.len() > 200 {
                            self.chat.remove(0);
                        }
                    }
                    ServerMsg::Error { message, .. } => self.status = message,
                    ServerMsg::Welcome { .. } | ServerMsg::Pong => {}
                },
            }
        }
    }

    fn online_tab(&mut self, ui: &mut egui::Ui) {
        match &self.conn {
            Conn::Offline | Conn::Connecting => {
                let connecting = matches!(self.conn, Conn::Connecting);
                egui::Grid::new("login").num_columns(2).show(ui, |ui| {
                    ui.label("Server");
                    ui.text_edit_singleline(&mut self.server_addr);
                    ui.end_row();
                    ui.label("Nickname");
                    ui.text_edit_singleline(&mut self.cfg.nickname);
                    ui.end_row();
                    ui.label("Server password");
                    ui.add(egui::TextEdit::singleline(&mut self.server_password).password(true));
                    ui.end_row();
                });
                let label = if connecting { "Connecting…" } else { "Connect" };
                if ui.add_enabled(!connecting, egui::Button::new(label)).clicked() {
                    self.conn = Conn::Connecting;
                    self.status.clear();
                    let _ = self.cmd.send(Command::Connect {
                        addr: self.server_addr.trim().to_owned(),
                        nickname: self.cfg.nickname.clone(),
                        password: self.server_password.clone(),
                    });
                }
                ui.add_space(8.0);
                ui.weak("Anyone can host a server: run revlink-server and open its port for TCP and UDP.");
            }
            Conn::Online { client_id, server_name } => {
                let (me, server_name) = (*client_id, server_name.clone());
                ui.horizontal(|ui| {
                    ui.strong(server_name);
                    if ui.button("Disconnect").clicked() {
                        let _ = self.cmd.send(Command::Disconnect);
                    }
                    if ui
                        .checkbox(&mut self.force_relay, "Always use the relay")
                        .on_hover_text("Send game traffic through the server even when a direct path exists.")
                        .changed()
                    {
                        let _ = self.cmd.send(Command::ForceRelay(self.force_relay));
                    }
                });
                ui.separator();
                match self.room.clone() {
                    Some(room) => self.room_view(ui, &room, me),
                    None => self.browser_view(ui),
                }
            }
        }
    }

    fn browser_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Rooms");
            if ui.button("Refresh").clicked() {
                self.send(ClientMsg::ListRooms);
            }
            ui.label("Password for joining");
            ui.add(egui::TextEdit::singleline(&mut self.join_password).password(true).desired_width(120.0));
        });
        if self.rooms.is_empty() {
            ui.weak("No rooms are open. Create one below.");
        }
        let mut join = None;
        egui::Grid::new("rooms").num_columns(5).striped(true).show(ui, |ui| {
            for r in &self.rooms {
                ui.label(format!("{}{}", if r.has_password { "🔒 " } else { "" }, r.name));
                ui.label(&r.game_name);
                ui.label(&r.host_nickname);
                ui.label(format!("{}/{}", r.players, r.max_players));
                let open = !r.started && r.players < r.max_players;
                let label = if r.started { "In match" } else { "Join" };
                if ui.add_enabled(open, egui::Button::new(label)).clicked() {
                    join = Some(r.id);
                }
                ui.end_row();
            }
        });
        if let Some(room) = join {
            let password = Some(self.join_password.clone()).filter(|p| !p.is_empty());
            self.send(ClientMsg::JoinRoom { room, password });
        }

        ui.add_space(12.0);
        ui.heading("Host a room");
        if self.installed.is_empty() {
            ui.weak("You have no installed games to host. Add your games folder in Settings.");
            return;
        }
        self.new_room_game = self.new_room_game.min(self.installed.len() - 1);
        let names: Vec<String> = self.installed.iter().map(|g| self.game_name(&g.id)).collect();
        egui::Grid::new("create").num_columns(2).show(ui, |ui| {
            ui.label("Room name");
            ui.text_edit_singleline(&mut self.new_room_name);
            ui.end_row();
            ui.label("Game");
            egui::ComboBox::from_id_salt("game").selected_text(&names[self.new_room_game]).show_ui(ui, |ui| {
                for (i, name) in names.iter().enumerate() {
                    ui.selectable_value(&mut self.new_room_game, i, name);
                }
            });
            ui.end_row();
            ui.label("Players");
            ui.add(egui::Slider::new(&mut self.new_room_max, 2..=8));
            ui.end_row();
            ui.label("Password (optional)");
            ui.add(egui::TextEdit::singleline(&mut self.new_room_password).password(true));
            ui.end_row();
        });
        if ui.button("Create room").clicked() {
            let name = if self.new_room_name.trim().is_empty() {
                format!("{}'s room", self.cfg.nickname)
            } else {
                self.new_room_name.clone()
            };
            self.send(ClientMsg::CreateRoom {
                name,
                game_id: self.installed[self.new_room_game].id.clone(),
                game_name: names[self.new_room_game].clone(),
                max_players: self.new_room_max,
                password: Some(self.new_room_password.clone()).filter(|p| !p.is_empty()),
                drop_in: false,
            });
        }
    }

    fn room_view(&mut self, ui: &mut egui::Ui, room: &RoomInfo, me: ClientId) {
        let is_host = room.host == me;
        let my_ready = room.members.iter().find(|m| m.client_id == me).is_some_and(|m| m.ready);
        ui.horizontal(|ui| {
            ui.heading(&room.name);
            ui.label(&room.game_name);
            if room.started {
                ui.strong("Match in progress");
            }
        });
        if !self.installed.iter().any(|g| g.id == room.game_id) {
            ui.colored_label(ui.visuals().warn_fg_color, "You do not have this room's game installed.");
        }
        egui::Grid::new("members").num_columns(4).striped(true).show(ui, |ui| {
            for m in &room.members {
                ui.label(format!("Seat {}", m.slot + 1));
                let tag = if m.client_id == room.host { " (host)" } else { "" };
                ui.label(format!("{}{tag}", m.nickname));
                ui.label(if m.client_id == room.host || m.ready { "Ready" } else { "Not ready" });
                ui.label(if m.client_id == me {
                    if self.udp_registered || room.members.len() == 1 { "You" } else { "You (no UDP link to server yet)" }
                } else {
                    match self.paths.get(&m.client_id) {
                        Some(NetPath::Direct) => "Direct connection",
                        Some(NetPath::Relay) => "Via relay",
                        None => "Connecting…",
                    }
                });
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            if is_host {
                if room.started {
                    if ui.button("End match").clicked() {
                        self.send(ClientMsg::EndMatch);
                    }
                } else if ui.button("Start match").clicked() {
                    self.send(ClientMsg::StartMatch);
                }
            } else if ui.button(if my_ready { "Not ready" } else { "Ready" }).clicked() {
                self.send(ClientMsg::SetReady { ready: !my_ready });
            }
            if ui.button(if is_host { "Close room" } else { "Leave" }).clicked() {
                self.send(ClientMsg::LeaveRoom);
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().max_height(ui.available_height() - 36.0).stick_to_bottom(true).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for line in &self.chat {
                ui.label(line);
            }
        });
        ui.horizontal(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut self.chat_input).hint_text("Message"));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("Send").clicked() || enter) && !self.chat_input.trim().is_empty() {
                let text = std::mem::take(&mut self.chat_input);
                self.send(ClientMsg::Chat { text });
                edit.request_focus();
            }
        });
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.label("Game folders, one per line (each holds one subfolder per game)");
        ui.add(egui::TextEdit::multiline(&mut self.game_dirs_text).desired_rows(4).desired_width(f32::INFINITY));
        if ui.add_enabled(!self.picker.busy(), egui::Button::new("Add a game folder…")).clicked() {
            self.picker.open(&ctx, pick::Target::GameDir, false, None);
        }
        if let Some(e) = &self.picker.error {
            ui.colored_label(theme::GOLD, e);
        }
        // What the file explorer returned.
        if let Some((target, path)) = self.picker.take() {
            let text = path.display().to_string();
            if target == pick::Target::GameDir {
                if !self.game_dirs_text.trim().is_empty() && !self.game_dirs_text.ends_with('\n') {
                    self.game_dirs_text.push('\n');
                }
                self.game_dirs_text.push_str(&text);
            }
        }
        ui.add_space(6.0);
        if ui.button("Save and rescan").clicked() {
            self.cfg.game_dirs = self.game_dirs_text.lines().map(revlink_core::config::clean_path).filter(|p| !p.as_os_str().is_empty()).collect();
            self.reload_library();
            // Keep the scan result in the footer unless saving failed.
            let scan_status = std::mem::take(&mut self.status);
            self.save_config();
            if self.status.is_empty() {
                self.status = scan_status;
            }
        }
        ui.add_space(12.0);
        ui.separator();
        ui.label("Game display");
        ui.weak("Initial D: written into the game's own initialD.ini and renderer.ini when it starts (the originals are kept next to them, ending in .revlink-original). Wangan Midnight: the picture resolution is set by our hook; on Linux a window size runs it in a window of that size, otherwise it takes the whole screen.");
        let mut changed = false;
        let mut limit = self.cfg.display.frame_limit == Some(true);
        if ui.checkbox(&mut limit, "Limit the game to 60 frames per second").changed() {
            self.cfg.display.frame_limit = Some(limit);
            changed = true;
        }
        const SIZES: [(&str, Option<(u32, u32)>); 5] = [
            ("Leave the game's own size", None),
            ("1280 × 720", Some((1280, 720))),
            ("1600 × 900", Some((1600, 900))),
            ("1920 × 1080", Some((1920, 1080))),
            ("2560 × 1440", Some((2560, 1440))),
        ];
        let shown = SIZES.iter().find(|(_, v)| *v == self.cfg.display.window).map_or("Custom", |(label, _)| *label);
        egui::ComboBox::from_label("Window size").selected_text(shown).show_ui(ui, |ui| {
            for (label, value) in SIZES {
                if ui.selectable_label(self.cfg.display.window == value, label).clicked() {
                    self.cfg.display.window = value;
                    changed = true;
                }
            }
        });
        const RENDER: [(&str, Option<(u32, u32)>); 6] = [
            ("The game's own (720p / 1360 × 768)", None),
            ("1280 × 720", Some((1280, 720))),
            ("1600 × 900", Some((1600, 900))),
            ("1920 × 1080", Some((1920, 1080))),
            ("2560 × 1440", Some((2560, 1440))),
            ("3840 × 2160", Some((3840, 2160))),
        ];
        let shown = RENDER.iter().find(|(_, v)| *v == self.cfg.display.render).map_or("Custom", |(label, _)| *label);
        egui::ComboBox::from_label("Picture resolution").selected_text(shown).show_ui(ui, |ui| {
            for (label, value) in RENDER {
                if ui.selectable_label(self.cfg.display.render == value, label).clicked() {
                    self.cfg.display.render = value;
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text("The size the games draw their picture at. Higher is sharper and needs a faster graphics card; your screen's size is a good choice. Initial D draws its 3D at 1280 × 720 and Wangan Midnight everything at 1360 × 768 unless you change it.");
        if changed {
            self.save_config();
        }
    }
}

impl eframe::App for App {
    fn on_exit(&mut self) {
        // Settings edited just before closing are still saved.
        if self.input_dirty {
            self.input_dirty = false;
            self.save_config();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_events();
        self.poll_game(ui.ctx());
        let ctx = ui.ctx().clone();
        // Keys drive the menus, unless a text field or a dialog has them.
        let dialog_open = self.cards.dialog.is_some();
        let nav = if ctx.egui_wants_keyboard_input() || dialog_open || self.rebinding.is_some() { Vec::new() } else { bigpicture::keyboard_nav(&ctx) };
        if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
            self.toggle_fullscreen(&ctx);
        }
        if self.tab == Tab::Library {
            if nav.contains(&bigpicture::Nav::Back) {
                if self.bp.layer != bigpicture::Layer::None {
                    self.back_layer();
                } else if self.fullscreen {
                    // Esc leaves full screen; it never enters it (F11 does).
                    self.toggle_fullscreen(&ctx);
                }
            }
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.library_tab(ui, &nav));
            self.cards_dialog(&ctx);
        } else {
            if nav.contains(&bigpicture::Nav::Back) {
                self.tab = Tab::Library;
            }
            egui::Panel::top("header").show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("◀  BACK").clicked() {
                        self.tab = Tab::Library;
                    }
                    ui.add_space(12.0);
                    let title = match self.tab {
                        Tab::Input => "INPUT",
                        Tab::Online => "SERVERS",
                        Tab::Settings => "SETTINGS",
                        Tab::Library => "",
                    };
                    ui.heading(egui::RichText::new(title).color(theme::CYAN));
                });
            });
            egui::Panel::bottom("status").show(ui, |ui| {
                ui.label(if self.status.is_empty() { " " } else { &self.status });
            });
            egui::CentralPanel::default().show(ui, |ui| match self.tab {
                Tab::Library => {}
                Tab::Input => self.input_tab(ui),
                Tab::Online => self.online_tab(ui),
                Tab::Settings => self.settings_tab(ui),
            });
        }

        self.poll_session(&ctx);
        self.flush_input_settings(&ctx);

        if let Some(path) = self.screenshot.clone() {
            self.frames += 1;
            let ctx = ui.ctx().clone();
            if self.frames == 5 {
                let done = ctx.clone();
                let callback = egui::ScreenshotCallback::new(move |image| {
                    if let Err(e) = save_png(&path, &image) {
                        eprintln!("screenshot failed: {e}");
                    }
                    done.send_viewport_cmd(egui::ViewportCommand::Close);
                    done.request_repaint();
                });
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
            }
            ctx.request_repaint();
        }
    }
}

fn save_png(path: &std::path::Path, image: &egui::ColorImage) -> anyhow::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, image.width() as u32, image.height() as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(image.as_raw())?;
    Ok(())
}
