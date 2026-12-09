//! `wmhook.dll`: revlink's in-process stand-in for the platform that
//! Wangan Midnight Maximum Tune 6RR expects around it.
//!
//! The game was built for a cabinet with a HASP dongle, a card reader, an
//! I/O board and a terminal on the network. This hook is loaded into the
//! game process (by `rl-inject`) and answers for the pieces that are not
//! there. It logs what the game asks for to the file named by
//! `REVLINK_HOOK_LOG`, so each stand-in is built from observed behaviour.
//!
//! The dongle image layout follows what OpenParrot (GPL-3.0) found
//! for the 6R builds of the game; the game decides whether it is enough.

pub mod amauth;
pub mod arena;
pub mod card;
pub mod controls;
pub mod gamelog;
pub mod dispenser;
pub mod dongle;
pub mod ffb;
pub mod jvs;
pub mod pe;
pub mod terminal;
pub mod wheel;

#[cfg(windows)]
mod d3d_trace;
#[cfg(windows)]
mod render_size;
#[cfg(windows)]
pub mod dinput_ffb;
#[cfg(windows)]
mod hook;
#[cfg(windows)]
mod winsock;
