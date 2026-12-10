//! vimp's launcher: find servers (LAN broadcast, favourites, recent, direct
//! connect, address and room codes), see their name, players, ping, password lock and protocol,
//! and start the game joined or hosting through the pack's own `play.ps1`; keep the pack up to
//! date from the project's GitHub Releases (`update`, `manifest`); import and back up the player's
//! saves (`saves`); show and change larp's own settings files with help on each option
//! (`game_settings`).
//!
//! The pieces are here, testable without a window; `main.rs` is the egui front.

pub mod browser;
pub mod demo;
pub mod dialog;
pub mod game_settings;
pub mod launch;
pub mod legal;
pub mod list;
pub mod manifest;
pub mod master;
pub mod pack;
pub mod query;
pub mod saves;
pub mod settings;
pub mod streamer;
pub mod theme;
pub mod update;
