//! vimp's launcher, FiveM style: find servers (LAN broadcast, favourites, recent, direct
//! connect, address and room codes), see their name, players, ping, password lock and protocol,
//! and start the game joined or hosting through the pack's own `play.ps1`; keep the pack up to
//! date from the project's GitHub Releases (`update`, `manifest`).
//!
//! The pieces are here, testable without a window; `main.rs` is the egui front.

pub mod browser;
pub mod launch;
pub mod manifest;
pub mod pack;
pub mod query;
pub mod settings;
pub mod update;
