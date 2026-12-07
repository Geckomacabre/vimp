//! The game, as the client core sees it. vimp.asi implements it with Script Hook VI
//! natives and Larp's script calls; tests implement it in memory ([`crate::stub::StubGame`]).

use vimp_proto::{EntityKind, EntityState, PlayerState};

/// A game entity reference: GTA VI's 16-byte handle (two script cells). Never sent on the wire.
pub type GameRef = [u64; 2];

pub fn valid(r: GameRef) -> bool {
    r != [0, 0]
}

pub type Ticket = u32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnStatus {
    Pending,
    Done(GameRef),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalVehicle {
    pub entity: GameRef,
    pub model: u64,
    /// -1 the driver.
    pub seat: i8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPlayer {
    pub ped: GameRef,
    /// Everything but `vehicle` (a net id the core fills in).
    pub state: PlayerState,
    pub vehicle: Option<LocalVehicle>,
}

pub trait Game {
    /// The local player's ped and state (None while loading).
    fn local_player(&mut self) -> Option<LocalPlayer>;
    /// Starts creating an entity (asynchronous in GTA VI: a script task).
    fn spawn(&mut self, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32) -> Ticket;
    fn spawn_status(&mut self, ticket: Ticket) -> SpawnStatus;
    fn delete(&mut self, entity: GameRef);
    fn exists(&mut self, entity: GameRef) -> bool;
    fn entity_pos(&mut self, entity: GameRef) -> Option<[f32; 3]>;
    /// Moves a remote player's ped toward `target` (tasks or set coords, the game's choice);
    /// `snap` asks for a teleport (large error, first placement).
    fn drive_ped(&mut self, ped: GameRef, target: &PlayerState, snap: bool);
    /// Puts a ped in a vehicle seat, or out of any (`None`).
    fn seat_ped(&mut self, ped: GameRef, vehicle: Option<GameRef>, seat: i8);
    /// An owned entity's transform, to stream.
    fn entity_state(&mut self, entity: GameRef) -> Option<EntityState>;
    /// Moves a replica entity toward `target`.
    fn drive_entity(&mut self, entity: GameRef, target: &EntityState, snap: bool);
    /// Moves the local player (radians; a NaN heading keeps the current one).
    fn teleport_local(&mut self, pos: [f32; 3], heading: f32);
    /// The side panel (overlay text format) or none.
    fn show_menu(&mut self, text: Option<&str>);
    /// The small bottom-right panel or none.
    fn show_hud(&mut self, text: Option<&str>);
    /// Keeps the game's input away while menus or chat are open (said every tick).
    fn hold_input(&mut self, on: bool);
    /// Calls a native by hash (SDK name hash or id) with raw cells; up to four return cells.
    fn invoke(&mut self, hash: u64, args: &[u64]) -> [u64; 4];
    fn native_exists(&mut self, hash: u64) -> bool;
    fn log(&mut self, line: &str);
}
