//! `cargo run -p revlink-core --example launch -- <game dir>`
//! Prepares and starts one game without the GUI, then waits for it.

use std::path::PathBuf;
use revlink_core::runner::DeviceFile;
use revlink_core::{config::Config, games, library, runner};
use revlink_title::{Log, TitleServer};

fn main() {
    let mut args = std::env::args().skip(1).map(PathBuf::from);
    let Some(game_dir) = args.next() else {
        eprintln!("usage: launch <game dir>");
        std::process::exit(2);
    };
    let run = || -> Result<std::process::ExitStatus, Box<dyn std::error::Error>> {
        let game = library::identify(&game_dir).ok_or("no known game in that folder")?;
        let info = games::get(&game.id).ok_or("no such game")?;
        let data_root = Config::data_dir().ok_or("no data folder on this system")?;
        let pki = revlink_title::pki::ensure(&data_root.join("pki"))?;
        let device_files = [
            DeviceFile { name: "billing.pub", contents: &pki.billing_pub },
            DeviceFile { name: "ca.crt", contents: &pki.ca_crt },
        ];
        let launch = runner::prepare(&game, info, &data_root, &device_files)?;
        // Local network services live for as long as the game runs.
        let title = TitleServer::start(
            Log::to_file(&data_root.join("logs").join("title.log")),
            &data_root.join("title"),
            &data_root.join("pki"),
        )?;
        // Developer aid: `REVLINK_PORT_OVERRIDE=8443=5555` sends one
        // service's traffic elsewhere, e.g. to a capture tool.
        let mut port_map = title.port_map();
        if let Ok(entry) = std::env::var("REVLINK_PORT_OVERRIDE") {
            let port = entry.split('=').next().unwrap_or_default();
            port_map = port_map.split(',').filter(|e| e.split('=').next() != Some(port)).collect::<Vec<_>>().join(",");
            port_map = format!("{port_map},{entry}");
        }
        let launch = launch.with_port_map(&port_map);
        println!("log: {}", launch.log.display());
        let (mut child, _lock) = launch.spawn()?;
        // Developer aid: stop the game after N seconds to exercise `stop`.
        if let Some(secs) = std::env::var("REVLINK_STOP_AFTER").ok().and_then(|s| s.parse().ok()) {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            runner::stop(&mut child);
        }
        Ok(child.wait()?)
    };
    match run() {
        Ok(status) => println!("game exited: {status}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
