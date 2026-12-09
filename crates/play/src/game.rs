//! Starting one game with its local network services.

use std::path::PathBuf;
use std::process::Child;
use revlink_core::config::Config;
use revlink_core::library::InstalledGame;
use revlink_core::runner::{self, DeviceFile, LaunchOptions};
use revlink_core::games::GameInfo;
use revlink_title::wm::WmServer;
use revlink_title::{Log, TitleServer};

/// A running game and the services that live exactly as long as it does.
pub struct RunningGame {
    pub game_id: String,
    pub child: Child,
    pub log: PathBuf,
    /// The game's network services; they stop with the game.
    _services: Box<dyn std::any::Any + Send>,
    /// Declared last so it is released after the game is stopped.
    _lock: Option<revlink_core::cabinet::CabinetLock>,
}

impl RunningGame {
    /// Whether the game has ended (reaping it when it has).
    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Ends the game, including its helper processes.
    pub fn stop(&mut self) {
        runner::stop_and_wait(&mut self.child);
    }

    /// The exit status, once the game has ended.
    pub fn status(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().ok().flatten()
    }
}

impl Drop for RunningGame {
    /// A game must not outlive the launcher that owns its services.
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            runner::stop_and_wait(&mut self.child);
        }
    }
}

/// Wangan Midnight Maximum Tune 6RR: its game server runs here, and the
/// hook is told where it is and which CA to trust.
fn start_wangan(game: &InstalledGame, data_root: &std::path::Path, options: &LaunchOptions) -> anyhow::Result<RunningGame> {
    let pki = data_root.join("pki");
    let ca_pem = revlink_title::pki::ca_pem(&pki)?;
    let log = Log::to_file(&data_root.join("logs").join("title.log"));
    let server = WmServer::start(log, &game.executable, &data_root.join("title"), &pki)?;
    let services = runner::WmServices { ca_pem, port: server.addr().port() };
    let launch = runner::prepare_wangan(game, data_root, &services, options)?;
    let log = launch.log.clone();
    let (child, lock) = launch.spawn()?;
    Ok(RunningGame { game_id: game.id.clone(), child, log, _services: Box::new(server), _lock: lock })
}

/// Prepares and starts `game` with `options`.
pub fn start(game: &InstalledGame, info: &GameInfo, options: &LaunchOptions) -> anyhow::Result<RunningGame> {
    let data_root = Config::data_dir().ok_or_else(|| anyhow::anyhow!("No data folder is available on this system."))?;
    let idac = info.is_idac();
    if info.is_wangan() {
        return start_wangan(game, &data_root, options);
    }
    if info.is_triforce() {
        // Dolphin needs no title server: the game only talks to its link peers.
        let launch = runner::prepare_triforce(game, &data_root, options)?;
        let log = launch.log.clone();
        let (child, lock) = launch.spawn()?;
        return Ok(RunningGame { game_id: game.id.clone(), child, log, _services: Box::new(()), _lock: lock });
    }
    let pki = revlink_title::pki::ensure(&data_root.join("pki"))?;
    let device_files = [
        DeviceFile { name: "billing.pub", contents: &pki.billing_pub },
        DeviceFile { name: "ca.crt", contents: &pki.ca_crt },
    ];
    // Initial D THE ARCADE uses the same SEGA services as Initial D Zero.
    let launch = if idac { runner::prepare_idac(game, &data_root, &device_files, options)? } else { runner::prepare_with(game, info, &data_root, &device_files, options)? };
    let log = Log::to_file(&data_root.join("logs").join("title.log"));
    let title = TitleServer::start(log, &data_root.join("title"), &data_root.join("pki"))?;
    let mut port_map = title.port_map();
    // Developer aid: `REVLINK_PORT_OVERRIDE=8443=5555` sends one service's
    // traffic elsewhere, e.g. to a capture tool.
    if let Ok(entry) = std::env::var("REVLINK_PORT_OVERRIDE") {
        let port = entry.split('=').next().unwrap_or_default();
        port_map = port_map.split(',').filter(|e| e.split('=').next() != Some(port)).collect::<Vec<_>>().join(",");
        port_map = format!("{port_map},{entry}");
    }
    // Initial D THE ARCADE's own game server, behind the address ALL.Net gives it.
    let idac_server = if idac {
        let server = revlink_title::idac::IdacServer::start(Log::to_file(&data_root.join("logs").join("title.log")), &data_root.join("pki"))?;
        port_map = format!("{port_map},{}={}", revlink_title::idac::ADVERTISED_PORT, server.addr().port());
        Some(server)
    } else {
        None
    };
    let launch = launch.with_port_map(&port_map);
    let log = launch.log.clone();
    let (child, lock) = launch.spawn()?;
    Ok(RunningGame { game_id: game.id.clone(), child, log, _services: Box::new((title, idac_server)), _lock: lock })
}
