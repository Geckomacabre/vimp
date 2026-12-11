//! vimp's client core, independent of the game: vimp.asi wraps it around Script Hook VI;
//! tests drive it with [`stub::StubGame`].

pub mod bot;
pub mod capture;
pub mod client;
mod transport;
pub mod combat;
pub mod game;
pub mod interp;
pub mod look;
pub mod loadout;
pub mod coop;
pub mod motion;
pub mod netstats;
pub mod police;
pub mod population;
pub mod scripted;
pub mod session;
pub mod stub;
pub mod ui;
pub mod vehicle;
pub mod world;
pub mod worldsync;

pub use client::{
    CShared, Client, ClientConfig, ClientScripts, LoadedResource, NoClientScripts, Phase,
    RESOURCE_CACHE_DIR, ResourceProgress, SharedGame, prefetch_resources,
};
pub use scripted::{ClientHost, ClientResources};
pub use combat::CombatConfig;
pub use coop::CoopConfig;
pub use population::{PopulationConfig, Role};
pub use motion::{MotionConfig, RemoteMotion};
pub use game::{Game, GameRef, LocalPlayer, LocalVehicle, SpawnStatus, Ticket};
pub use world::{ClientWorld, ScriptRequest};
pub use look::AppearanceConfig;
pub use loadout::LoadoutConfig;
pub use vehicle::{VehicleConfig, VehicleOp};
pub use worldsync::WorldConfig;
