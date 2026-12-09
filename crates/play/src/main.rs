//! Headless launcher: `rl-play solo|host|join`. The same code the launcher
//! window uses, for testing and for playing without a screen of its own.

use clap::{Parser, Subcommand};
use std::net::SocketAddr;
use std::path::PathBuf;
use revlink_core::runner::LaunchOptions;
use revlink_core::{games, library};
use revlink_play::{game, online};
use tokio::sync::mpsc;

#[derive(Parser)]
#[command(version)]
struct Args {
    /// The game's folder.
    #[arg(long)]
    game: PathBuf,
    /// Run in a window.
    #[arg(long)]
    windowed: bool,
    /// Read the first pad from the keyboard (W/A/S/D, P, O, Q, E).
    #[arg(long)]
    keyboard_pad: bool,
    /// Use the launcher's saved controls (wheel, pad, keyboard) instead of
    /// the defaults, so a test writes what the launcher would.
    #[arg(long)]
    saved_input: bool,
    #[command(subcommand)]
    mode: Mode,
}

#[derive(Subcommand)]
enum Mode {
    /// Play alone. F-Zero AX can start several cabinets of one link on this
    /// PC (`--cabinets 2` to 4); they run in windows.
    Solo {
        #[arg(long, default_value_t = 1)]
        cabinets: u8,
    },
    /// Host a match: runs a lobby server. Initial D waits for the other
    /// player; Wangan Midnight starts at once and others drop in.
    Host {
        #[arg(long, default_value_t = SocketAddr::from(([0, 0, 0, 0], revlink_core::DEFAULT_PORT)))]
        bind: SocketAddr,
        #[arg(long, default_value = "Player 1")]
        nickname: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long, default_value = "revlink match")]
        room: String,
        /// Room size for games that take more than two (Wangan Midnight: 2 to 4).
        #[arg(long, default_value_t = 4)]
        players: u8,
        /// Send everything through the server's relay (testing).
        #[arg(long)]
        force_relay: bool,
    },
    /// Join a match hosted at `server` (host:port).
    Join {
        server: String,
        #[arg(long, default_value = "Player 2")]
        nickname: String,
        #[arg(long)]
        password: Option<String>,
        /// Send everything through the server's relay.
        #[arg(long)]
        force_relay: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let args = Args::parse();
    let installed = library::identify(&args.game).ok_or_else(|| anyhow::anyhow!("no known game in {}", args.game.display()))?;
    let info = games::get(&installed.id).ok_or_else(|| anyhow::anyhow!("{} is not in the game list", installed.id))?;
    let (windowed, keyboard_pad) = (args.windowed, args.keyboard_pad);
    let saved = if args.saved_input {
        let path = revlink_core::config::Config::default_path().ok_or_else(|| anyhow::anyhow!("no settings folder on this system"))?;
        Some(revlink_core::config::Config::load(&path)?.input_for(&installed.id))
    } else {
        None
    };
    let adjust = move |mut o: LaunchOptions| {
        o.windowed |= windowed;
        if let Some(input) = &saved {
            o.input = input.clone();
        }
        if keyboard_pad {
            o.input.device = revlink_core::input::Device::Keyboard;
        }
        o
    };

    let (params, _server) = match args.mode {
        Mode::Solo { cabinets } => {
            if !(1..=revlink_core::triforce::MAX_LINKS).contains(&cabinets) {
                anyhow::bail!("--cabinets takes 1 to {}", revlink_core::triforce::MAX_LINKS);
            }
            if cabinets > 1 && !info.is_triforce() {
                anyhow::bail!("only F-Zero AX can run several cabinets on this PC");
            }
            let mut running = Vec::new();
            for number in 0..cabinets {
                let mut options = adjust(LaunchOptions::from_env());
                if cabinets > 1 {
                    options.windowed = true;
                    options.cabinet_link = Some((number, cabinets));
                }
                running.push(game::start(&installed, info, &options)?);
                println!("cabinet {}: log {}", number + 1, running[usize::from(number)].log.display());
            }
            while running.iter_mut().any(|r| !r.exited()) {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            for r in &mut running {
                println!("game exited: {:?}", r.status());
            }
            return Ok(());
        }
        Mode::Host { bind, nickname, password, room, players, force_relay } => {
            let (addr, handle) = online::host_server(bind, "revlink host".to_owned(), password.clone()).await?;
            println!("lobby server listening on {addr}; others join with: rl-play join <your address>:{}", addr.port());
            let params = online::Params {
                server: format!("127.0.0.1:{}", addr.port()),
                nickname,
                password,
                game_id: installed.id.clone(),
                game_name: info.display_name().to_owned(),
                role: online::Role::Host { room_name: room },
                max_players: players,
                drop_in: online::drop_in_game(info),
                cabinet_link: online::cabinet_link_game(info),
                force_relay,
            };
            (params, Some(handle))
        }
        Mode::Join { server, nickname, password, force_relay } => (
            online::Params {
                server,
                nickname,
                password,
                game_id: installed.id.clone(),
                game_name: info.display_name().to_owned(),
                role: online::Role::Join { room: None },
                max_players: 2,
                drop_in: online::drop_in_game(info),
                cabinet_link: online::cabinet_link_game(info),
                force_relay,
            },
            None,
        ),
    };

    let launcher: online::Launcher = {
        let installed = installed.clone();
        Box::new(move |options| game::start(&installed, info, &adjust(options)))
    };
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let (cancel_tx, cancel_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = cancel_tx.send(());
    });
    let session = tokio::spawn(online::run(params, launcher, events_tx, cancel_rx));
    while let Some(event) = events.recv().await {
        match event {
            online::Event::Status(s) => println!("{s}"),
            online::Event::Room(r) => println!("room \"{}\": {} player(s)", r.name, r.members.len()),
            online::Event::Started { seat } => println!("game started (seat {seat})"),
            online::Event::Ended(why) => {
                println!("{why}");
                break;
            }
        }
    }
    let _ = session.await;
    Ok(())
}
