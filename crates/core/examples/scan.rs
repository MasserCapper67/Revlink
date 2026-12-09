//! `cargo run -p revlink-core --example scan -- <games dir>...`
//! Reports the games found in the subfolders of each folder.

use std::path::PathBuf;
use revlink_core::{games, library};

fn main() {
    let roots: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    if roots.is_empty() {
        eprintln!("usage: scan <games dir>...");
        std::process::exit(2);
    }
    for game in library::scan(&roots) {
        let info = games::get(&game.id).expect("found games are in the list");
        println!(
            "{} -> {} [{}] runner={:?} alternatives={:?} exe2={}",
            game.dir.display(),
            info.display_name(),
            game.id,
            info.runner,
            game.alternatives,
            game.executable2.is_some(),
        );
    }
}
