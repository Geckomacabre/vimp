//! The game, as the client core sees it. vimp.asi implements it with Script Hook VI
//! natives and Larp's script calls; tests implement it in memory ([`crate::stub::StubGame`]).

use vimp_proto::{EntityKind, EntityState, PlayerState, VehicleDetail};

use crate::vehicle::{NearVehicle, VehicleOp};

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
    /// An entity's model hash (0 if unknown): for entities other plugins made.
    fn entity_model(&mut self, _entity: GameRef) -> u64 {
        0
    }
    /// Moves a remote player's ped toward `target` (tasks or set coords, the game's choice);
    /// `snap` asks for a teleport (large error, first placement).
    fn drive_ped(&mut self, ped: GameRef, target: &PlayerState, snap: bool);
    /// Puts a ped in a vehicle seat, or out of any (`None`).
    fn seat_ped(&mut self, ped: GameRef, vehicle: Option<GameRef>, seat: i8);
    /// Tasks a ped to walk to a vehicle and get into `seat` (-1 the driver's), as a player does.
    /// Whether it was tasked (false: the game cannot, and the caller seats it at once).
    fn ped_enter(&mut self, _ped: GameRef, _vehicle: GameRef, _seat: i8) -> bool {
        false
    }
    /// Tasks a ped to get out of its vehicle, as a player does. Whether it was tasked.
    fn ped_leave(&mut self, _ped: GameRef, _vehicle: GameRef) -> bool {
        false
    }
    /// An owned entity's transform, to stream.
    fn entity_state(&mut self, entity: GameRef) -> Option<EntityState>;
    /// Moves a replica entity toward `target`.
    fn drive_entity(&mut self, entity: GameRef, target: &EntityState, snap: bool);
    // ---- remote motion (`remote_motion = tasks`, `vehicle_smoothing = 1`). The defaults fall
    // back to the placement above.

    /// Tasks a remote ped to walk/run/sprint toward `goal` (move blend 1, 2 or 3); `target` is
    /// where it should be now (for games that cannot animate).
    fn ped_go(&mut self, ped: GameRef, _goal: [f32; 3], _blend: f32, target: &PlayerState) {
        self.drive_ped(ped, target, false);
    }
    /// Makes a remote ped jump.
    fn ped_jump(&mut self, _ped: GameRef) {}
    /// Makes a remote ped climb or vault what is in front of it.
    fn ped_climb(&mut self, _ped: GameRef) {}
    /// Knocks a remote ped down (its player fell: ragdoll) or lets it get up again.
    fn ped_down(&mut self, _ped: GameRef, _down: bool) {}
    /// Makes a remote ped crouch, or stand again.
    fn ped_crouch(&mut self, _ped: GameRef, _on: bool) {}
    /// A ped (the local player's or a copy) points at `at` (world coordinates; said every frame
    /// while it points: the arm follows), or stops (`None`).
    fn ped_point(&mut self, _ped: GameRef, _at: Option<[f32; 3]>) {}
    /// Where the local player points: far along the gameplay camera's view. None: unknown.
    fn point_target(&mut self) -> Option<[f32; 3]> {
        None
    }
    /// A menu that is not vimp's is open (another plugin's, the game's pause menu): the point key
    /// does nothing meanwhile.
    fn other_menu_open(&mut self) -> bool {
        false
    }
    /// Turns a standing remote ped to `heading` (radians).
    fn ped_face(&mut self, _ped: GameRef, _heading: f32) {}
    /// Teleports a remote ped (tasks mode's snap): position and heading, no velocity.
    fn place_ped(&mut self, ped: GameRef, target: &PlayerState) {
        self.drive_ped(ped, target, true);
    }
    /// An entity's rotation (pitch, roll, yaw in radians), if known.
    fn entity_rot(&mut self, _entity: GameRef) -> Option<[f32; 3]> {
        None
    }
    /// Steers a replica vehicle by physics: sets its velocity and rotation, never its position
    /// (`target` is where it should be, for games that cannot simulate).
    fn steer_entity(&mut self, entity: GameRef, _vel: [f32; 3], _rot: [f32; 3], target: &EntityState) {
        self.drive_entity(entity, target, false);
    }
    /// An entity's velocity (m/s, world), if known.
    fn entity_velocity(&mut self, _entity: GameRef) -> Option<[f32; 3]> {
        None
    }
    /// Moves a replica vehicle by physics: sets its velocity and its rotation, each only if given.
    fn move_entity(&mut self, entity: GameRef, vel: Option<[f32; 3]>, rot: Option<[f32; 3]>, target: &EntityState) {
        if vel.is_some() || rot.is_some() {
            self.steer_entity(entity, vel.unwrap_or(target.vel), rot.unwrap_or(target.rot), target);
        }
    }
    /// Sets a replica's angular velocity (rad/s, world axes), as GTA V's blender gives a clone its owner's.
    fn spin_entity(&mut self, _entity: GameRef, _w: [f32; 3]) {}
    /// Whether an entity is in the air (touching nothing) and how high above the ground under it (m), if known.
    fn in_air(&mut self, _entity: GameRef) -> Option<(bool, f32)> {
        None
    }
    /// Turns an entity's gravity on or off.
    fn set_gravity(&mut self, _entity: GameRef, _on: bool) {}
    /// A vehicle's steering as the game holds it (-1 right .. 1 left of full lock), if readable.
    fn steering(&mut self, _vehicle: GameRef) -> Option<f32> {
        None
    }
    /// Writes a replica vehicle's steering (-1 .. 1) for this frame, as the game's own driver
    /// tasks do. Whether it was written.
    /// A vehicle's pedals as the game holds them (throttle -1 reverse .. 1, brake 0 .. 1, handbrake
    /// 0 .. 1), if readable.
    fn pedals(&mut self, _vehicle: GameRef) -> Option<[f32; 3]> {
        None
    }
    /// Writes a replica vehicle's pedals for this frame, as the game's own driver tasks do.
    /// Whether they were written.
    fn set_pedals(&mut self, _vehicle: GameRef, _pedals: [f32; 3]) -> bool {
        false
    }
    fn set_steering(&mut self, _vehicle: GameRef, _v: f32) -> bool {
        false
    }
    // ---- combat (`combat = 1`, `friendly_fire = 1`). The defaults do nothing.

    /// An entity's health (None if unknown).
    fn health(&mut self, _entity: GameRef) -> Option<i32> {
        None
    }
    /// Sets an entity's health (0 kills it); `killer` may be null.
    fn set_health(&mut self, _entity: GameRef, _health: i32, _killer: GameRef) {}
    /// Dead (a ped) or destroyed (a vehicle).
    fn is_dead(&mut self, _entity: GameRef) -> bool {
        false
    }
    /// Has `attacker` damaged `victim` since the record was last cleared?
    fn damaged_by(&mut self, _victim: GameRef, _attacker: GameRef) -> bool {
        false
    }
    /// Forgets who last damaged `victim`.
    fn clear_damage(&mut self, _victim: GameRef) {}
    /// Applies damage someone did to an entity we own (our ped or an owned entity).
    fn apply_damage(&mut self, _entity: GameRef, _kind: EntityKind, _amount: i32, _attacker: GameRef, _weapon: u32) {}
    /// Puts a weapon (32-bit hash; 0 unarmed: the weapon is put away) in a replica ped's hand.
    fn ped_weapon(&mut self, _ped: GameRef, _weapon: u32) {}
    /// A replica ped uses the gadget `weapon` in its hand as its player does: the flashlight lit
    /// (`light`), the item-interaction state `item_state` (0: none; the rod's stages). Said on a
    /// change and after every draw.
    fn ped_gadget(&mut self, _ped: GameRef, _weapon: u32, _light: bool, _item_state: u32) {}
    /// The weapons a ped carries (32-bit hashes, unarmed left out). None: not readable now.
    fn carried_weapons(&mut self, _ped: GameRef) -> Option<Vec<u32>> {
        None
    }
    /// Gives a copy these weapons to carry, none put in its hand (the one its player holds stays
    /// there). Asynchronous: what was started.
    fn stow_weapons(&mut self, _ped: GameRef, _weapons: &[u32]) -> crate::loadout::Stowed {
        crate::loadout::Stowed::default()
    }
    /// Replays a remote player's shot from its replica (a visual bullet: no damage).
    fn fire_shot(&mut self, _shooter: GameRef, _from: [f32; 3], _to: [f32; 3], _weapon: u32) {}
    /// A replica ped aims at a point (or stops, `None`).
    fn ped_aim(&mut self, ped: GameRef, at: Option<[f32; 3]>, heading: f32) {
        if at.is_some() {
            self.ped_face(ped, heading);
        }
    }
    // ---- vehicles

    /// Turns a replica vehicle's wheels (-1 right .. 1 left).
    fn steer_wheels(&mut self, _vehicle: GameRef, _bias: f32) {}
    /// Starts a replica vehicle's engine (lights, sound).
    fn engine_on(&mut self, _vehicle: GameRef) {}
    /// A copy of a vehicle someone else owns takes no damage here (`on`): its health and death
    /// are its owner's. Placed every frame, a copy scraped the ground or the local traffic and blew
    /// up on one screen only (a bike, 2026-12-08). Off again when we come to own it.
    fn guard_replica(&mut self, _vehicle: GameRef, _on: bool) {}
    /// A vehicle's switches (`vimp_proto::vehicle_flags`: engine, lights, siren...) and which of
    /// them this game can read: (flags, known). Read with every update of a vehicle we own.
    fn vehicle_switches(&mut self, _vehicle: GameRef) -> (u16, u16) {
        (0, 0)
    }
    /// A vehicle's detail (colours, damage, lock, health...): the fields this game can read,
    /// named in `has`. None: none now.
    fn vehicle_detail(&mut self, _vehicle: GameRef) -> Option<VehicleDetail> {
        None
    }
    /// Makes one change to a replica vehicle (one this game cannot make is skipped).
    fn vehicle_op(&mut self, _vehicle: GameRef, _op: &VehicleOp) {}
    /// The vehicles this game has within `radius` m of any of `at` (parked, ambient, scripts'),
    /// alive, with their model, position and whether someone is at the wheel: candidates to stand
    /// for another player's car ([`crate::vehicle::pick_twin`]). Empty when the game cannot list.
    fn vehicles_near(&mut self, _at: &[[f32; 3]], _radius: f32) -> Vec<NearVehicle> {
        Vec::new()
    }
    /// A vehicle of this game now stands for another player's: kept from despawning (a mission
    /// entity, unless a script already holds it) and no longer taken for ambient traffic.
    fn adopt_vehicle(&mut self, _vehicle: GameRef) {}

    // ---- population (`population = 1`). The defaults find nothing and suppress nothing.

    /// The ambient ped or vehicle (the game's: not a mission entity, not a player) nearest `at`
    /// within `radius` m, alive.
    fn closest_ambient(&mut self, _kind: EntityKind, _at: [f32; 3], _radius: f32) -> Option<GameRef> {
        None
    }
    /// Every ambient ped or vehicle (as [`Game::closest_ambient`]'s) within `radius` m of any of
    /// `centres`, when the game can list its entities (Script Hook VI's `world_get_all`); `None`
    /// when it cannot now, and population is found by sampling `closest_ambient` instead.
    fn ambient_near(&mut self, _kind: EntityKind, _centres: &[[f32; 3]], _radius: f32) -> Option<Vec<GameRef>> {
        None
    }
    /// Every ped or vehicle the game has, unchecked (Script Hook VI's `world_get_all`), for a
    /// listing checked a few a tick with [`Game::is_ambient_near`]; `None` when it cannot list now.
    fn list_entities(&mut self, _kind: EntityKind) -> Option<Vec<GameRef>> {
        None
    }
    /// One listed entity is ambient (not a mission entity, not a player, alive) and within `radius`
    /// m of any of `centres`.
    fn is_ambient_near(&mut self, _e: GameRef, _kind: EntityKind, _centres: &[[f32; 3]], _radius: f32) -> bool {
        false
    }
    /// Keeps the game from making ambient peds and traffic this frame (said every frame).
    fn suppress_population(&mut self) {}
    /// The vehicle a ped is in, and its seat (-1 the driver).
    fn ped_vehicle(&mut self, _ped: GameRef) -> Option<(GameRef, i8)> {
        None
    }
    /// A vehicle's driver.
    fn vehicle_driver(&mut self, _vehicle: GameRef) -> Option<GameRef> {
        None
    }
    /// A free passenger seat (0 the first after the driver's) of a vehicle, if any.
    fn free_seat(&mut self, _vehicle: GameRef) -> Option<i8> {
        None
    }
    /// The vehicle a ped is getting into and the seat it is going for (-1 the driver's), while it
    /// gets in.
    fn entering(&mut self, _ped: GameRef) -> Option<(GameRef, i8)> {
        None
    }
    /// Who sits in a seat of a vehicle (-1 the driver's).
    fn seat_occupant(&mut self, vehicle: GameRef, seat: i8) -> Option<GameRef> {
        if seat == -1 { self.vehicle_driver(vehicle) } else { None }
    }
    /// The ped stops what it is doing (getting in, here).
    fn stop_tasks(&mut self, _ped: GameRef) {}
    /// Another player's copy `from` fired at `at`: this game's own pedestrians on foot within
    /// `radius` m run from it, as they would from the local player's gunfire (a scripted shot
    /// raises nothing for the game's people). How many were told.
    fn scare_peds(&mut self, _from: GameRef, _at: [f32; 3], _radius: f32) -> usize {
        0
    }
    // ---- time and weather (`world_sync = 1`). The defaults know nothing and do nothing.

    /// The game clock: hours, minutes, seconds.
    fn clock(&mut self) -> Option<(u8, u8, u8)> {
        None
    }
    fn set_clock(&mut self, _hours: u8, _minutes: u8, _seconds: u8) {}
    /// Stops the game clock (or lets it run).
    fn pause_clock(&mut self, _paused: bool) {}
    /// The weather: previous type, next type, and how far it has gone toward the next (0..1).
    fn weather(&mut self) -> Option<(u32, u32, f32)> {
        None
    }
    /// Sets the weather (a type hash): at once (`transition_s` 0) or over that many seconds.
    fn set_weather(&mut self, _weather: u32, _transition_s: f32) {}
    /// Keeps the game's own weather cycle from moving on (or lets it again).
    fn freeze_weather(&mut self, _frozen: bool) {}
    /// Gives the clock and the weather back to the game (left the server, sync off).
    fn release_world(&mut self) {}

    // ---- appearance (`appearance = 1`). The defaults know nothing and do nothing.

    /// What a ped wears (clothing, hair): appearance keys `item | variant << 32`, in the game's
    /// order. None: not known now (never sent as an empty look); Some(empty): wears nothing.
    fn worn_look(&mut self, _ped: GameRef) -> Option<Vec<u64>> {
        None
    }
    /// Dresses a ped (a replica) in these keys over its own body. Asynchronous; a newer look for
    /// the same ped replaces one not started yet.
    fn apply_look(&mut self, _ped: GameRef, _items: &[u64]) {}

    // ---- co-op (`crate::coop`). The defaults know nothing and do nothing.

    /// The local player's wanted level (0 none), if readable.
    fn wanted_level(&mut self) -> Option<u8> {
        None
    }
    /// Clears the local player's wanted level.
    fn clear_wanted(&mut self) {}

    // ---- police across players (`crate::police`). The defaults know nothing and do nothing.

    /// A ped's gun, combat target, whether it is police, and its rounds (None: not readable).
    fn ped_combat(&mut self, _ped: GameRef) -> Option<crate::police::PedCombat> {
        None
    }
    /// Sends `ped` to fight `target` (the game's combat task).
    fn task_combat(&mut self, _ped: GameRef, _target: GameRef) {}
    /// The game's maximum wanted level, and setting it.
    fn max_wanted(&mut self) -> Option<u8> {
        None
    }
    fn set_max_wanted(&mut self, _level: u8) {}
    /// The outfit asset the game dressed an NPC from (a 12-byte reference), if readable.
    fn npc_outfit(&mut self, _ped: GameRef) -> Option<[u32; 3]> {
        None
    }
    /// Dresses an NPC copy from its original's outfit asset (asynchronous).
    fn dress_npc(&mut self, _ped: GameRef, _outfit: [u32; 3]) {}
    /// A bullet from `shooter` that hurts what it hits by `damage` (0: as [`Game::fire_shot`]).
    fn fire_bullet(&mut self, shooter: GameRef, from: [f32; 3], to: [f32; 3], weapon: u32, damage: i32) {
        let _ = damage;
        self.fire_shot(shooter, from, to, weapon);
    }
    /// Puts a map blip on an entity (another player's copy); the blip, if made.
    fn blip_entity(&mut self, _entity: GameRef) -> Option<GameRef> {
        None
    }
    /// Puts a map blip at a position (an objective); the blip, if made.
    fn blip_coords(&mut self, _pos: [f32; 3]) -> Option<GameRef> {
        None
    }
    fn remove_blip(&mut self, _blip: GameRef) {}
    /// Story co-op: the local game's active mission (an id, 0 none), its stage and the objective
    /// marker's position, if this game can read them.
    fn mission_status(&mut self) -> Option<(u32, u16, Option<[f32; 3]>)> {
        None
    }
    /// The cutscene playing (an id, 0 when one plays but its id is unknown), if this game can tell.
    fn cutscene(&mut self) -> Option<u32> {
        None
    }
    /// Skips the cutscene playing.
    fn skip_cutscene(&mut self) {}
    /// One listed object (`list_entities(Object)`) is a prop the local player has (a mission
    /// entity vimp did not make, not attached, alive) within `radius` m of `at`.
    fn is_own_prop_near(&mut self, _e: GameRef, _at: [f32; 3], _radius: f32) -> bool {
        false
    }

    /// Moves the local player (radians; a NaN heading keeps the current one).
    fn teleport_local(&mut self, pos: [f32; 3], heading: f32);
    /// The world's collision is loaded around the local player (after a long teleport).
    fn ground_loaded(&mut self) -> bool {
        true
    }
    /// Holds the local player where it is (a long teleport waiting for the ground), or lets go.
    fn hold_local(&mut self, _on: bool) {}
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
