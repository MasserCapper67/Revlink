//! Game data, library discovery and settings shared by the revlink
//! launcher. No networking and no UI lives here.

pub mod cabinet;
pub mod cards;
pub mod config;
pub mod gameini;
pub mod games;
pub mod idac;
pub mod input;
pub mod library;
pub mod oldname;
pub mod runner;
pub mod triforce;

/// Default TCP and UDP port of a revlink lobby server.
pub const DEFAULT_PORT: u16 = 27480;
