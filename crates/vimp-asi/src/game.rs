//! The game through Script Hook VI natives (by SDK name) and Larp's script calls.
//!
//! - Entities are made only with Larp's `script_call` into the title's own wrappers (program
//!   0x48391B87): the async natives crash when a plugin calls them. One request is in flight at
//!   a time, from vimp's script fiber; its task is pinned by Larp and read at +0x28 (the new
//!   entity's reference) until it is there, then unpinned.
//! - Remote peds: `remote_motion = place` sets SET_ENTITY_COORDS_NO_OFFSET, heading and velocity
//!   each tick (gliding); `tasks` (default) gives them TASK_GO_STRAIGHT_TO_COORD / TASK_JUMP so
//!   the game's locomotion animates them. Natives are called by name through Script Hook VI's
//!   native-names.txt; no signature table is involved (that is vimp-script's, for Lua).
//! - Replica vehicles: `vehicle_smoothing = 0` places them like peds; `1` (default) sets only
//!   velocity and rotation so gravity, collision and suspension keep them on the road.
//!
//! Argument layouts below are taken from the title's own scripts (the game-scripts dump,
//! studied; `Vm.Native(hash, rva, returns, args...)`), file:line at each call.
//! - The local player's velocity is taken from its positions (GET_ENTITY_VELOCITY's cell layout
//!   is not confirmed).

use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::time::Instant;

use vimp_client::{Game, GameRef, LocalPlayer, LocalVehicle, SpawnStatus, Ticket, VehicleOp};
use vimp_client::combat;
use vimp_client::vehicle::NearVehicle;
use vimp_proto::{EntityKind, EntityState, PlayerState, VehicleDetail, detail, entity_flags, flags, vehicle_flags};
use vimp_script::natives::{c2f, f2c, pack_xy, sdk_hash, vec_of};

use crate::carlook::{self, CarLooks};
use crate::ffi;
use crate::look::{Dresser, LookNatives, Worn, guarded_read, parse_worn};

/// The title's "native" script program and its creation wrappers (build b99f876b74d4a77f).
pub(crate) const PROGRAM: u32 = 0x4839_1B87;
const PED_WRAPPER: u32 = 0x1_8247;
const OBJECT_WRAPPER: u32 = 0x1_BE38;
const VEHICLE_WRAPPER: u32 = 0xFFFF_FF01;
/// Larp holds at most this many pins; vimp keeps well under.
const RETRIES: u32 = 30;
const SPAWN_TIMEOUT_MS: u128 = 20_000;
/// Vehicle details: the windows, doors and wheels read (the indices the title's scripts use).
const WINDOWS: [u8; 4] = [0, 1, 2, 3];
const DOORS: [u8; 6] = [0, 1, 2, 3, 4, 5];
const TYRES: [u8; 6] = [0, 1, 2, 3, 4, 5];
/// The damage natives, all needed to read damage.
// Vehicle switches by hash (unnamed in native-names.txt; names from VISE's 1.0.2.1 table, shapes from
// the title's scripts):
/// GET_IS_VEHICLE_ENGINE_RUNNING(v) -> bool (handler 0x4A839C0 -> 0x4AB1900, returns a byte; 38+ calls
/// as (v) in the scripts).
const ENGINE_RUNNING: u64 = 0xD336_13CF_E552_CF8A;
/// SET_VEHICLE_SIREN(v, on) (0x4A94660; the scripts pass 1).
const SET_SIREN: u64 = 0xBF8D_B170_0AE9_3DC1;
/// _IS_PED_PRESSING_HORN(ped) -> bool (0x4BD1390; called as (ped) in the scripts).
const PRESSING_HORN: u64 = 0x379E_C409_C764_E2E7;
/// _PLAY_VEHICLE_HORN_FOR_DURATION(v, ms) (0x4A8C540; the scripts pass 3000, 10000).
const HORN_FOR: u64 = 0x7301_8455_AC00_2583;
/// _STOP_VEHICLE_HORN(v) (0x4A95A40).
const STOP_HORN: u64 = 0xF11E_7CCD_193A_47CC;
/// A vehicle state flag by hash (0x4A83F70 -> 0x4AB14C0): the bit of the flag's index (0x6BEE0) in
/// the vehicle light component's resolved mask (component+0x20, as the game's own test 0x6BD00 ->
/// 0x4EC39F0 reads it). VISE calls it _GET_LIGHTS_STATE; it takes any flag hash.
const FLAG_SET: u64 = 0x67AB_7A08_3869_3A63;
/// Headlights on: the flag the car's light logic (0x4EC4230) computes from the light mode and time
/// of day, and SET_VEHICLE_LIGHTS (0x58E01F0) requests (key at 0x146700B88).
const FLAG_HEADLIGHTS: u32 = 0xC6A2_C4F2;
/// Full beam: the flag SET_VEHICLE_FULLBEAM (0x4A9D610) requests (key at 0x146700B8C).
const FLAG_FULLBEAM: u32 = 0xE3A0_BAC9;
/// A replica's horn sounds this long per call, and is called again before it ends while held.
/// Larp's give wrapper (re-aimed at VI_GIVE_ITEM_TO_PED_ASYNC, larp 2026-12-07).
const GIVE_WRAPPER: u32 = 0xFFFF_FF08;
const GIVE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const HORN_MS: u64 = 1500;
const HORN_AGAIN: std::time::Duration = std::time::Duration::from_millis(1000);

const DAMAGE_READERS: [&str; 4] = ["IS_VEHICLE_WINDOW_INTACT", "_IS_VEHICLE_DOOR_BROKEN", "IS_VEHICLE_DOOR_FULLY_OPEN", "IS_VEHICLE_TYRE_BURST"];

/// Native hashes by name, and whether this build's table has them.
struct Natives {
    known: HashMap<&'static str, (u64, bool)>,
    /// Natives called by hash (unnamed in the table), and whether this build has them.
    hashes: HashMap<u64, bool>,
}

/// The car look code's view of the game (natives by hash, the log).
impl carlook::Calls for Natives {
    fn call(&mut self, hash: u64, args: &[u64]) -> Option<[u64; 4]> {
        self.hashes.entry(hash).or_insert_with(|| ffi::exists(hash)).then(|| ffi::call(hash, args))
    }
    fn log(&mut self, line: &str) {
        ffi::log(line);
    }
}

impl Natives {
    fn new() -> Self {
        Self { known: HashMap::new(), hashes: HashMap::new() }
    }
    fn get(&mut self, name: &'static str) -> Option<u64> {
        let e = *self.known.entry(name).or_insert_with(|| {
            let h = sdk_hash(name);
            (h, ffi::exists(h))
        });
        e.1.then_some(e.0)
    }
    fn call(&mut self, name: &'static str, args: &[u64]) -> Option<[u64; 4]> {
        let h = self.get(name)?;
        Some(ffi::call(h, args))
    }
    /// A native by its hash (one the table has no name for); None when this build lacks it.
    fn call_hash(&mut self, hash: u64, args: &[u64]) -> Option<[u64; 4]> {
        carlook::Calls::call(self, hash, args)
    }
    fn has_hash(&mut self, hash: u64) -> bool {
        *self.hashes.entry(hash).or_insert_with(|| ffi::exists(hash))
    }
}

enum Job {
    Queued,
    /// Asked; the task is pinned (`pin`) and its result read each tick.
    Running { task: u64, pin: u64, since: Instant },
    Retry { at: Instant, tries: u32 },
    Done(GameRef),
    Failed(String),
}

struct Spawn {
    ticket: Ticket,
    kind: EntityKind,
    model: u64,
    pos: [f32; 3],
    heading: f32,
    job: Job,
    tries: u32,
}

pub struct LarpGame {
    n: Natives,
    next_ticket: Ticket,
    spawns: VecDeque<Spawn>,
    finished: HashMap<Ticket, SpawnStatus>,
    last_local: Option<([f32; 3], Instant)>,
    last_vel: [f32; 3],
    last_pos: HashMap<GameRef, ([f32; 3], Instant)>,
    /// `exists` probes logged (see there).
    gone_told: u32,
    menu_shown: bool,
    hud_shown: bool,
    holding: bool,
    started: Instant,
    /// `combat = 1`: weapons, aiming and shots are read from the local player.
    pub combat: bool,
    /// `friendly_fire = 1`: replica peds can be hurt (not invincible, no proofs).
    pub friendly_fire: bool,
    /// `stance_sync = 1`: the local player's crouch and falls are read (and copies made to follow).
    pub stance: bool,
    /// What each entity vimp made is (vehicles explode rather than lose health).
    kinds: HashMap<GameRef, EntityKind>,
    /// The local ped's ammo for its weapon: a drop is a shot (IS_PED_SHOOTING fallback).
    last_ammo: Option<(u32, i32)>,
    /// GET_GAMEPLAY_CAM_ROT's unit, once known (true: degrees).
    cam_degrees: Option<bool>,
    /// Larp lists entities (`world_get_all`): false once it said it cannot.
    lists: bool,
    /// Per kind (peds, vehicles): the buffer a listing is made into, sized from the last count.
    list_cap: [usize; 3],
    /// Appearance: replicas being dressed; the worn list last read (checked against the game);
    /// reading turned off (a list not shaped as expected, or the last run stopped while reading);
    /// the marker file kept while the first read runs.
    dresser: Dresser,
    worn_checked: Option<Vec<Worn>>,
    worn_off: bool,
    worn_tried: bool,
    pub look_marker: Option<std::path::PathBuf>,
    /// GTA VI car looks (paint, neon, tint, styling) read from owned cars and put on replicas.
    car_looks: CarLooks,
    /// Replicas whose owner holds the horn: when it was last sounded.
    horns: HashMap<GameRef, Instant>,
    /// Weapons given to replica peds (a ped must own a weapon before it can hold it), and the
    /// give tasks still running: ped, weapon, task, pin, started.
    given: std::collections::HashSet<(GameRef, u32)>,
    giving: Vec<(GameRef, u32, u64, u64, Instant)>,
    /// The local player's held weapon as last logged (a change is logged once, for the log).
    held_logged: u32,
    /// Gives the script thread was not ready for: ped, weapon, tries.
    give_retry: Vec<(GameRef, u32, u32)>,
    give_off: bool,
    /// The local ped standing on another player's vehicle (a boat's deck): ragdoll off meanwhile.
    steadied: bool,
    steady_told: bool,
    /// The density natives found or not, logged once (`suppress_population`).
    density_told: bool,
}

/// Natives for the dresser (a borrow of LarpGame's table); `check`: a replica's worn list may be
/// read back (the local player's has been read fine this session).
struct LookCtx<'a>(&'a mut Natives, bool);

impl LookNatives for LookCtx<'_> {
    fn native(&mut self, name: &'static str, args: &[u64]) -> Option<[u64; 4]> {
        self.0.call(name, args)
    }
    fn ped_exists(&mut self, ped: GameRef) -> bool {
        self.0.call("DOES_ENTITY_EXIST", &[ped[0], ped[1]]).is_some_and(|r| r[0] & 0xFF != 0)
    }
    fn worn(&mut self, ped: GameRef) -> Option<Vec<u64>> {
        if !self.1 {
            return None;
        }
        let arr = self.0.call("_0x21657BA953693A3B", &[ped[0], ped[1]])?[0];
        parse_worn(arr, &mut guarded_read).ok().map(|w| w.iter().map(|w| w.key).collect())
    }
}

impl Default for LarpGame {
    fn default() -> Self {
        Self::new()
    }
}

impl LarpGame {
    /// Held horns on replicas sound in short calls renewed while held, so a lost "off" (the
    /// replica gone, its owner left) ends within HORN_MS.
    fn sound_horns(&mut self) {
        if self.horns.is_empty() {
            return;
        }
        let now = Instant::now();
        let due: Vec<GameRef> = self.horns.iter().filter(|(_, t)| now.duration_since(**t) >= HORN_AGAIN).map(|(v, _)| *v).collect();
        for v in due {
            if !self.exists(v) {
                self.horns.remove(&v);
                continue;
            }
            self.n.call_hash(HORN_FOR, &[v[0], v[1], HORN_MS]);
            self.horns.insert(v, now);
        }
    }

    pub fn new() -> Self {
        Self {
            n: Natives::new(),
            next_ticket: 0,
            spawns: VecDeque::new(),
            finished: HashMap::new(),
            last_local: None,
            last_vel: [0.0; 3],
            last_pos: HashMap::new(),
            gone_told: 0,
            menu_shown: false,
            hud_shown: false,
            holding: false,
            started: Instant::now(),
            combat: true,
            friendly_fire: true,
            stance: false,
            kinds: HashMap::new(),
            last_ammo: None,
            cam_degrees: None,
            lists: true,
            list_cap: [256, 768, 1024],
            dresser: Dresser::default(),
            worn_checked: None,
            worn_off: false,
            worn_tried: false,
            look_marker: None,
            car_looks: CarLooks::default(),
            horns: HashMap::new(),
            given: std::collections::HashSet::new(),
            giving: Vec::new(),
            held_logged: 0,
            give_retry: Vec::new(),
            give_off: false,
            steadied: false,
            steady_told: false,
            density_told: false,
        }
    }

    /// The seat `ped` has in `v`: GET_PED_IN_VEHICLE_SEAT(v, seat) for the driver (-1) and the
    /// seats after it, so passengers are not all put in the front seat (0) on the other side.
    fn seat_of(&mut self, v: GameRef, ped: GameRef) -> i8 {
        for seat in -1i8..=6 {
            let Some(r) = self.n.call("GET_PED_IN_VEHICLE_SEAT", &[v[0], v[1], i64::from(seat) as u64]) else { return 0 };
            if [r[0], r[1]] == ped {
                return seat;
            }
        }
        0
    }

    /// GET_ENTITY_SPEED_VECTOR(e, 0) -> Vector3 (world velocity): the game's scripts.
    /// Used only where it agrees with the velocity from positions (`fallback`), in case its
    /// second argument turns out to mean entity-relative here.
    fn physics_velocity(&mut self, e: GameRef, fallback: [f32; 3]) -> [f32; 3] {
        let Some(r) = self.n.call("GET_ENTITY_SPEED_VECTOR", &[e[0], e[1], 0]) else { return fallback };
        let v = vec_of(&r);
        if !v.iter().all(|c| c.is_finite()) {
            return fallback;
        }
        let diff = ((v[0] - fallback[0]).powi(2) + (v[1] - fallback[1]).powi(2) + (v[2] - fallback[2]).powi(2)).sqrt();
        let len = (fallback[0] * fallback[0] + fallback[1] * fallback[1] + fallback[2] * fallback[2]).sqrt();
        if diff <= (len * 0.5).max(3.0) { v } else { fallback }
    }

    // ---- combat (natives and layouts from the title's scripts, file:line at each)

    /// GET_PLAYER_INDEX() -> Player: the game's scripts.
    fn player_index(&mut self) -> Option<u64> {
        self.n.call("GET_PLAYER_INDEX", &[]).map(|r| r[0])
    }

    /// GET_CURRENT_PED_WEAPON(ped, &hash, 0, 0) -> bool; the hash is 32 bits (compared as i32
    /// right after): the game's scripts.
    fn current_weapon(&mut self, ped: GameRef) -> u32 {
        let mut out = [0u64; 4];
        let p = out.as_mut_ptr() as u64;
        let w = match self.n.call("GET_CURRENT_PED_WEAPON", &[ped[0], ped[1], p, 0, 0]) {
            Some(_) => out[0] as u32,
            None => 0,
        };
        if w != self.held_logged {
            // Which hash a held tool (binoculars, flashlight) reads as, for the copies.
            self.held_logged = w;
            ffi::log(&format!("vimp: you hold weapon {w:#010x}"));
        }
        w
    }

    /// Ammo for `weapon`: GET_PED_AMMO_TYPE_FROM_WEAPON(ped, weapon) then
    /// GET_PED_AMMO_BY_TYPE(ped, type): the game's scripts and :23342.
    fn ammo(&mut self, ped: GameRef, weapon: u32) -> Option<i32> {
        let t = self.n.call("GET_PED_AMMO_TYPE_FROM_WEAPON", &[ped[0], ped[1], u64::from(weapon)])?[0];
        if t as u32 == 0 {
            return None;
        }
        Some(self.n.call("GET_PED_AMMO_BY_TYPE", &[ped[0], ped[1], t])?[0] as u32 as i32)
    }

    /// Where the local player aims: the entity under the reticle
    /// (GET_ENTITY_PLAYER_IS_FREE_AIMING_AT(player, &entity): the game's scripts,
    /// else 60 m along the gameplay camera (GET_GAMEPLAY_CAM_COORD():
    /// the game's scripts; GET_GAMEPLAY_CAM_ROT(2): :140268).
    fn aim_point(&mut self, heading: f32, player: Option<u64>) -> Option<[f32; 3]> {
        if let Some(pl) = player {
            let mut out = [0u64; 4];
            let p = out.as_mut_ptr() as u64;
            let hit = self.n.call("GET_ENTITY_PLAYER_IS_FREE_AIMING_AT", &[pl, p]).is_some_and(|r| r[0] & 0xFF != 0);
            let e = [out[0], out[1]];
            if hit && e != [0, 0]
                && let Some(c) = self.coords(e)
            {
                return Some([c[0], c[1], c[2] + 0.3]);
            }
        }
        let cam = vec_of(&self.n.call("GET_GAMEPLAY_CAM_COORD", &[])?);
        let rot = vec_of(&self.n.call("GET_GAMEPLAY_CAM_ROT", &[2])?);
        if cam == [0.0; 3] {
            return None;
        }
        let degrees = match self.cam_degrees {
            Some(d) => d,
            None => {
                use std::f32::consts::{FRAC_PI_2, TAU};
                let near = |a: f32, b: f32| {
                    let d = (b - a).rem_euclid(TAU);
                    d.min(TAU - d) < 0.6
                };
                if rot[0].abs() > FRAC_PI_2 + 0.1 || rot[2].abs() > TAU + 0.1 {
                    self.cam_degrees = Some(true);
                    true
                } else if near(rot[2].to_radians(), heading) && !near(rot[2], heading) {
                    true
                } else {
                    !near(rot[2], heading)
                }
            }
        };
        let (pitch, yaw) = if degrees { (rot[0].to_radians(), rot[2].to_radians()) } else { (rot[0], rot[2]) };
        let d = combat::direction(pitch, yaw);
        Some([cam[0] + d[0] * 60.0, cam[1] + d[1] * 60.0, cam[2] + d[2] * 60.0])
    }

    /// The local player's weapon, aim and shooting flags.
    fn combat_state(&mut self, ped: GameRef, heading: f32, fl: &mut u16) -> (u32, [f32; 3]) {
        let weapon = self.current_weapon(ped);
        let player = self.player_index();
        // IS_PLAYER_FREE_AIMING(player): the game's scripts; with
        // IS_PED_AIMING_FROM_COVER(ped) (:29931) and IS_PED_SHOOTING(ped) (:29935) beside it.
        let aiming = player.is_some_and(|p| self.n.call("IS_PLAYER_FREE_AIMING", &[p]).is_some_and(|r| r[0] & 0xFF != 0))
            || self.flag("IS_PED_AIMING_FROM_COVER", ped);
        let mut shooting = self.flag("IS_PED_SHOOTING", ped);
        // Fallback: the clip's ammo going down with the same weapon in hand is a shot.
        if weapon != 0 {
            let ammo = self.ammo(ped, weapon);
            if let (Some(a), Some((w, before))) = (ammo, self.last_ammo)
                && w == weapon
                && a < before
            {
                shooting = true;
            }
            self.last_ammo = ammo.map(|a| (weapon, a));
        } else {
            self.last_ammo = None;
        }
        if aiming {
            *fl |= flags::AIMING;
        }
        if shooting {
            *fl |= flags::SHOOTING;
        }
        let aim = if aiming || shooting { self.aim_point(heading, player).unwrap_or([0.0; 3]) } else { [0.0; 3] };
        (weapon, aim)
    }

    fn ped(&mut self) -> Option<GameRef> {
        let r = self.n.call("PLAYER_PED_ID", &[])?;
        let r = [r[0], r[1]];
        (r != [0, 0]).then_some(r)
    }

    fn coords(&mut self, e: GameRef) -> Option<[f32; 3]> {
        let r = self.n.call("GET_ENTITY_COORDS", &[e[0], e[1], 0])?;
        Some(vec_of(&r))
    }

    fn heading(&mut self, e: GameRef) -> f32 {
        self.n.call("GET_ENTITY_HEADING", &[e[0], e[1]]).map_or(0.0, |r| c2f(r[0]))
    }

    fn model(&mut self, e: GameRef) -> u64 {
        self.n.call("GET_ENTITY_MODEL", &[e[0], e[1]]).map_or(0, |r| r[0])
    }

    fn flag(&mut self, name: &'static str, e: GameRef) -> bool {
        self.n.call(name, &[e[0], e[1]]).is_some_and(|r| r[0] & 0xFF != 0)
    }

    fn set_coords(&mut self, e: GameRef, p: [f32; 3]) {
        self.n.call("SET_ENTITY_COORDS_NO_OFFSET", &[e[0], e[1], pack_xy(p[0], p[1]), f2c(p[2]), 0, 0, 0, f2c(0.0)]);
    }

    fn set_heading(&mut self, e: GameRef, h: f32) {
        self.n.call("SET_ENTITY_HEADING", &[e[0], e[1], f2c(h)]);
    }

    /// GET_ENTITY_ROTATION(entity, order 2) -> Vector3: the game's scripts.
    /// Returned in radians with the yaw taken from GET_ENTITY_HEADING. The rotation's units are
    /// checked against the heading (radians or degrees); None if neither fits.
    fn rotation(&mut self, e: GameRef) -> Option<[f32; 3]> {
        let r = vec_of(&self.n.call("GET_ENTITY_ROTATION", &[e[0], e[1], 2])?);
        let heading = self.heading(e);
        let near = |a: f32, b: f32| {
            let d = (b - a).rem_euclid(std::f32::consts::TAU);
            d.min(std::f32::consts::TAU - d) < 0.05
        };
        let r = if near(r[2], heading) {
            r
        } else if near(r[2].to_radians(), heading) {
            [r[0].to_radians(), r[1].to_radians(), r[2].to_radians()]
        } else {
            return None;
        };
        Some([r[0], r[1], heading])
    }

    /// SET_ENTITY_ROTATION(entity, Vector3, order 2, 0): the game's scripts
    /// (radians there: -1.5707964).
    fn set_rotation(&mut self, e: GameRef, r: [f32; 3]) {
        self.n.call("SET_ENTITY_ROTATION", &[e[0], e[1], pack_xy(r[0], r[1]), f2c(r[2]), 2, 0]);
    }

    /// SET_ENTITY_VELOCITY(entity, Vector3): the game's scripts (and VI Menu's super
    /// jump, proven in game).
    fn set_velocity(&mut self, e: GameRef, v: [f32; 3]) {
        self.n.call("SET_ENTITY_VELOCITY", &[e[0], e[1], pack_xy(v[0], v[1]), f2c(v[2])]);
    }

    /// Velocity from the last position seen (m/s), smoothed a little.
    fn velocity_of(&mut self, e: GameRef, p: [f32; 3]) -> [f32; 3] {
        let now = Instant::now();
        let v = match self.last_pos.get(&e) {
            Some((q, t)) => {
                let dt = now.duration_since(*t).as_secs_f32();
                if dt > 0.001 && dt < 1.0 { [(p[0] - q[0]) / dt, (p[1] - q[1]) / dt, (p[2] - q[2]) / dt] } else { [0.0; 3] }
            }
            None => [0.0; 3],
        };
        self.last_pos.insert(e, (p, now));
        if self.last_pos.len() > 2048 {
            self.last_pos.retain(|_, (_, t)| now.duration_since(*t).as_secs() < 10);
        }
        v
    }

    /// Ped settings for a remote player's ped: kept, unbothered, unhurt.
    fn tame(&mut self, ped: GameRef) {
        self.n.call("SET_ENTITY_AS_MISSION_ENTITY", &[ped[0], ped[1], 1, 1]);
        self.n.call("SET_BLOCKING_OF_NON_TEMPORARY_EVENTS", &[ped[0], ped[1], 1]);
        if self.friendly_fire {
            // Hurtable, so our hits register (and are sent to its owner):
            // SET_ENTITY_CAN_BE_DAMAGED(e, 1): the game's scripts;
            // SET_ENTITY_PROOFS(e, 0, 0): the game's scripts.
            self.n.call("SET_ENTITY_INVINCIBLE", &[ped[0], ped[1], 0]);
            self.n.call("SET_ENTITY_CAN_BE_DAMAGED", &[ped[0], ped[1], 1]);
            self.n.call("SET_ENTITY_PROOFS", &[ped[0], ped[1], 0, 0]);
            // A story protagonist's model comes up as the player's ally, and the game will not let
            // you aim at it (the crossed-out reticle, 2026-12-08). The civilian group, as the scripts
            // set it: SET_PED_RELATIONSHIP_GROUP_HASH(ped, 0xE884F9B9 = joaat "CIV"):
            // the game's scripts.
            self.n.call("SET_PED_RELATIONSHIP_GROUP_HASH", &[ped[0], ped[1], 0xFFFF_FFFF_E884_F9B9]);
        } else {
            self.n.call("SET_ENTITY_INVINCIBLE", &[ped[0], ped[1], 1]);
        }
        self.n.call("SET_PED_CAN_RAGDOLL", &[ped[0], ped[1], 0]);
        // SET_PED_KEEP_TASK(ped, 1): the game's scripts.
        self.n.call("SET_PED_KEEP_TASK", &[ped[0], ped[1], 1]);
    }

    fn request(&mut self, s: &Spawn) -> Result<(u64, u64), i32> {
        let Some(l) = ffi::larp() else { return Err(-100) };
        let xy = pack_xy(s.pos[0], s.pos[1]);
        let z = f2c(s.pos[2]);
        let mut a = [0u64; 13];
        let (offset, argc) = match s.kind {
            EntityKind::Ped => {
                a[0] = s.model;
                a[1] = xy;
                a[2] = z;
                a[3] = f2c(s.heading);
                a[6] = 1;
                a[10] = 1;
                (PED_WRAPPER, 13)
            }
            EntityKind::Object => {
                a[0] = s.model;
                a[1] = xy;
                a[2] = z;
                (OBJECT_WRAPPER, 10)
            }
            EntityKind::Vehicle => {
                // The 96-byte vehicle request (VI Menu's layout) and a cancellation token.
                a[0] = s.model;
                a[3] = 0xFFFF_FFFF << 32;
                a[4] = xy;
                a[5] = z;
                a[6] = f2c(s.heading);
                a[7] = 1 << 16;
                a[8] = 1 << 40;
                a[10] = f2c(-1.0) << 32;
                a[12] = 0;
                (VEHICLE_WRAPPER, 13)
            }
        };
        let mut ret = [0u64; 1];
        let mut pin = 0u64;
        // SAFETY: Larp's script_call with our buffers (13 or 10 cells in, 1 out, a pin out),
        // from vimp's script fiber.
        let rc = unsafe { (l.script_call)(PROGRAM, offset, a.as_ptr(), argc, ret.as_mut_ptr(), 1, &mut pin) };
        if rc != ffi::SCRIPT_OK || ret[0] == 0 {
            if pin != 0 {
                // SAFETY: the pin Larp just gave.
                unsafe { (l.script_unpin)(pin) };
            }
            return Err(rc);
        }
        Ok((ret[0], pin))
    }

    /// The task's result: Some(ref) once made; Err(()) if it finished without one.
    fn task_result(task: u64) -> Result<Option<GameRef>, ()> {
        if task < 0x10000 {
            return Err(());
        }
        // SAFETY: the task is a live script object while Larp's pin holds it (read only).
        let (status, r) = unsafe {
            let q = task as *const u64;
            (std::ptr::read_volatile(q.add(2)), [std::ptr::read_volatile(q.add(5)), std::ptr::read_volatile(q.add(6))])
        };
        if r != [0, 0] {
            return Ok(Some(r));
        }
        if (status >> 16) & 0xFF == 5 { Err(()) } else { Ok(None) }
    }

    fn unpin(pin: u64) {
        if pin != 0
            && let Some(l) = ffi::larp()
        {
            // SAFETY: a pin from script_call, given back once.
            unsafe { (l.script_unpin)(pin) };
        }
    }

    /// Moves the spawn queue on, then the dressing of replicas (a new one only while no spawn is
    /// in flight): called each tick from vimp's script fiber.
    pub fn pump_spawns(&mut self) {
        self.pump_entities();
        let may_start = !matches!(self.spawns.front().map(|s| &s.job), Some(Job::Running { .. }));
        if self.dresser.busy() {
            let check = self.worn_checked.is_some() && !self.worn_off;
            self.dresser.pump(&mut LookCtx(&mut self.n, check), may_start);
        }
        self.pump_gives();
    }

    /// Standing on another player's vehicle (a boat's deck, a truck bed): that vehicle is moved to
    /// follow its owner, and each correction knocked the local ped over (2026-12-08, a boat). While
    /// the local ped stands on a vehicle with a replica vehicle within 15 m, it does not ragdoll:
    /// IS_PED_ON_VEHICLE(ped), SET_PED_CAN_RAGDOLL(ped, on),
    /// SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT(ped, on).
    fn steady_on_replica(&mut self, ped: GameRef, pos: [f32; 3]) {
        let on = self.flag("IS_PED_ON_VEHICLE", ped) && {
            let cars: Vec<GameRef> = self.kinds.iter().filter(|(_, k)| matches!(k, EntityKind::Vehicle)).map(|(e, _)| *e).collect();
            cars.into_iter().any(|e| self.coords(e).is_some_and(|c| dist3(c, pos) < 15.0))
        };
        if on != self.steadied {
            let v = u64::from(!on);
            self.n.call("SET_PED_CAN_RAGDOLL", &[ped[0], ped[1], v]);
            self.n.call("SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT", &[ped[0], ped[1], v]);
            self.steadied = on;
            if !self.steady_told {
                self.steady_told = true;
                ffi::log(&format!("vimp: standing on another player's vehicle: ragdoll {}", if on { "off" } else { "on again" }));
            }
        }
    }

    /// Finished weapon gives: the pin goes back and the weapon is put in the ped's hand.
    fn pump_gives(&mut self) {
        for (ped, weapon, tries) in std::mem::take(&mut self.give_retry) {
            if self.give_weapon(ped, weapon) {
                continue;
            }
            // Failed again: give_weapon queued it anew (tries 0); keep the count, up to 20 tries.
            if let Some(i) = self.give_retry.iter().position(|r| r.0 == ped && r.1 == weapon) {
                if tries + 1 >= 20 {
                    self.give_retry.remove(i);
                } else {
                    self.give_retry[i].2 = tries + 1;
                }
            }
        }
        if self.giving.is_empty() {
            return;
        }
        let mut done = Vec::new();
        self.giving.retain(|&(ped, weapon, task, pin, since)| {
            if crate::look::task_done(task) || since.elapsed() > GIVE_WAIT {
                crate::look::unpin(pin);
                done.push((ped, weapon));
                false
            } else {
                true
            }
        });
        for (ped, weapon) in done {
            self.n.call("SET_CURRENT_PED_WEAPON", &[ped[0], ped[1], u64::from(weapon), 1, 0, 0, 0, 4]);
        }
    }

    /// Larp's give wrapper (VI_GIVE_ITEM_TO_PED_ASYNC, the one VI Menu gives weapons with): the
    /// ped (2 cells), the 48-byte give request (weapon at +0x10, 1 at +0x18, ammo at +0x1C, reason
    /// 0xE4DF46D5 at +0x24, equip at +0x28), token 0, the task type.
    fn give_weapon(&mut self, ped: GameRef, weapon: u32) -> bool {
        if self.give_off || self.given.contains(&(ped, weapon)) {
            return false;
        }
        let mut b = [0u8; 48];
        b[0x10..0x14].copy_from_slice(&weapon.to_le_bytes());
        b[0x18..0x1C].copy_from_slice(&1u32.to_le_bytes());
        b[0x1C..0x20].copy_from_slice(&9999u32.to_le_bytes());
        b[0x24..0x28].copy_from_slice(&0xE4DF_46D5u32.to_le_bytes());
        b[0x28..0x2C].copy_from_slice(&1u32.to_le_bytes());
        let mut a = [0u64; 13];
        a[0] = ped[0];
        a[1] = ped[1];
        for i in 0..6 {
            a[2 + i] = u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap_or([0; 8]));
        }
        a[9] = 0xF80;
        match crate::look::task_call(GIVE_WRAPPER, &a) {
            Ok((task, pin)) => {
                self.given.insert((ped, weapon));
                if self.given.len() > 512 {
                    self.given.clear();
                }
                self.giving.push((ped, weapon, task, pin, Instant::now()));
                ffi::log(&format!("vimp: weapons: giving {weapon:#010x} to a player's ped"));
                true
            }
            Err(rc) => {
                if matches!(rc, -2 | -3 | -100) {
                    self.give_off = true;
                    ffi::log(&format!("vimp: weapons: larp has no give wrapper (status {rc}); replicas hold no guns (a larp from 2026-12-07 or later has it)"));
                } else if !self.give_retry.iter().any(|r| r.0 == ped && r.1 == weapon) {
                    if rc != ffi::SCRIPT_NOT_READY {
                        ffi::log(&format!("vimp: weapons: giving {weapon:#x} to a player's ped failed (status {rc}); trying again"));
                    }
                    self.give_retry.push((ped, weapon, 0));
                }
                false
            }
        }
    }

    fn pump_entities(&mut self) {
        let Some(mut s) = self.spawns.pop_front() else { return };
        let now = Instant::now();
        let job = std::mem::replace(&mut s.job, Job::Queued);
        s.job = match job {
            Job::Queued => self.start(&s),
            Job::Retry { at, tries } if now >= at => {
                s.tries = tries;
                self.start(&s)
            }
            j @ Job::Retry { .. } => j,
            Job::Running { task, pin, since } => match Self::task_result(task) {
                Ok(Some(r)) => {
                    Self::unpin(pin);
                    self.kinds.insert(r, s.kind);
                    if s.kind == EntityKind::Ped {
                        self.tame(r);
                    } else {
                        self.n.call("SET_ENTITY_AS_MISSION_ENTITY", &[r[0], r[1], 1, 1]);
                    }
                    Job::Done(r)
                }
                Ok(None) if now.duration_since(since).as_millis() < SPAWN_TIMEOUT_MS => Job::Running { task, pin, since },
                Ok(None) => {
                    Self::unpin(pin);
                    Job::Failed("the game did not make it in 20 s".into())
                }
                Err(()) => {
                    Self::unpin(pin);
                    self.retry(&s)
                }
            },
            j => j,
        };
        match &s.job {
            Job::Done(r) => {
                self.finished.insert(s.ticket, SpawnStatus::Done(*r));
            }
            Job::Failed(w) => {
                self.finished.insert(s.ticket, SpawnStatus::Failed(w.clone()));
            }
            // In flight: stays at the front (one request at a time).
            Job::Running { .. } => self.spawns.push_front(s),
            // Waiting to retry: others may go first.
            _ => self.spawns.push_back(s),
        }
    }

    fn start(&mut self, s: &Spawn) -> Job {
        match self.request(s) {
            Ok((task, pin)) => match Self::task_result(task) {
                Ok(Some(r)) => {
                    Self::unpin(pin);
                    Job::Done(r)
                }
                Ok(None) => Job::Running { task, pin, since: Instant::now() },
                Err(()) => {
                    // Refused at once (no owning script on that thread, model, pool): later.
                    Self::unpin(pin);
                    self.retry(s)
                }
            },
            Err(ffi::SCRIPT_NOT_READY) => Job::Retry { at: Instant::now() + std::time::Duration::from_millis(50), tries: s.tries },
            Err(rc) => Job::Failed(format!("script_call refused (status {rc})")),
        }
    }

    fn retry(&mut self, s: &Spawn) -> Job {
        if s.tries + 1 >= RETRIES {
            Job::Failed(format!("the game refused {:?} {:#x} {RETRIES} times", s.kind, s.model))
        } else {
            Job::Retry { at: Instant::now() + std::time::Duration::from_millis(100), tries: s.tries + 1 }
        }
    }

    /// The worn list read and checked (see `look`). None: off, or not readable now.
    fn read_worn(&mut self, ped: GameRef) -> Option<Vec<u64>> {
        if self.worn_off {
            return None;
        }
        let first = !self.worn_tried;
        if first {
            self.worn_tried = true;
            if let Some(m) = &self.look_marker {
                if m.exists() {
                    self.worn_off = true;
                    ffi::log(&format!(
                        "vimp: the last run stopped while reading your clothes for the first time: your look is not sent (delete {} to try again)",
                        m.display()
                    ));
                    return None;
                }
                let _ = std::fs::write(m, b"vimp was reading the worn clothes list
");
            }
            ffi::log("vimp: reading your worn clothes for appearance sync (first time)");
        }
        // _0x21657BA953693A3B(ped) -> the worn array the game's scripts.
        let arr = self.n.call("_0x21657BA953693A3B", &[ped[0], ped[1]]).map(|r| r[0]);
        let parsed = match arr {
            Some(a) => parse_worn(a, &mut guarded_read),
            None => Err("the native is not in native-names.txt".into()),
        };
        if first && let Some(m) = &self.look_marker {
            let _ = std::fs::remove_file(m);
        }
        let worn = match parsed {
            Ok(w) => w,
            Err(why) => {
                self.worn_off = true;
                ffi::log(&format!("vimp: your worn clothes cannot be read ({why}): your look is not sent"));
                return None;
            }
        };
        if self.worn_checked.as_ref() != Some(&worn) {
            // Each new list: every slot as the game names it (_0xDD880D8F2B9452E2(item),
            // the game's scripts, else this is not the list it seems.
            for w in &worn {
                let slot = self.n.call("_0xDD880D8F2B9452E2", &[w.key & 0xFFFF_FFFF]).map(|r| r[0] as u32);
                if slot != Some(w.slot) {
                    self.worn_off = true;
                    ffi::log(&format!("vimp: your worn clothes list does not check out (item {:#x}: slot {:#x}, the game says {slot:x?}): your look is not sent", w.key & 0xFFFF_FFFF, w.slot));
                    return None;
                }
            }
            if first || self.worn_checked.is_none() {
                ffi::log(&format!("vimp: you wear {} items; your look is sent to the others", worn.len()));
            }
            // What changed, item and slot (finding the beard and colour slots at a barber, 2026-12-08).
            let old: Vec<Worn> = self.worn_checked.clone().unwrap_or_default();
            let fmt = |w: &Worn| format!("{:08x}:{:08x} slot {:08x}", w.key & 0xFFFF_FFFF, w.key >> 32, w.slot);
            let on: Vec<String> = worn.iter().filter(|w| !old.contains(w)).map(fmt).collect();
            let off: Vec<String> = old.iter().filter(|w| !worn.contains(w)).map(fmt).collect();
            if old.is_empty() {
                ffi::log(&format!("vimp: worn: {}", on.join(", ")));
            } else if !on.is_empty() || !off.is_empty() {
                ffi::log(&format!("vimp: worn changed: on [{}] off [{}]", on.join(", "), off.join(", ")));
            }
            self.worn_checked = Some(worn.clone());
        }
        Some(worn.iter().map(|w| w.key).collect())
    }

    /// Lets go of every request (vimp unloading).
    pub fn cancel_spawns(&mut self) {
        self.dresser.cancel(&mut LookCtx(&mut self.n, false));
        for s in self.spawns.drain(..) {
            if let Job::Running { pin, .. } = s.job {
                Self::unpin(pin);
            }
        }
    }

    pub fn uptime_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

impl Game for LarpGame {
    fn local_player(&mut self) -> Option<LocalPlayer> {
        // Once a frame: car look changes made two seconds ago are read back (logged).
        self.car_looks.tick(&mut self.n, Instant::now());
        self.sound_horns();
        let ped = self.ped()?;
        let pos = self.coords(ped)?;
        self.steady_on_replica(ped, pos);
        let now = Instant::now();
        let vel = match self.last_local {
            Some((p, t)) => {
                let dt = now.duration_since(t).as_secs_f32();
                if dt > 0.001 && dt < 1.0 {
                    let raw = [(pos[0] - p[0]) / dt, (pos[1] - p[1]) / dt, (pos[2] - p[2]) / dt];
                    // A teleport is not a speed.
                    if raw.iter().map(|c| c * c).sum::<f32>().sqrt() > 150.0 { [0.0; 3] } else { raw }
                } else {
                    self.last_vel
                }
            }
            None => [0.0; 3],
        };
        let vel = [self.last_vel[0] * 0.5 + vel[0] * 0.5, self.last_vel[1] * 0.5 + vel[1] * 0.5, self.last_vel[2] * 0.5 + vel[2] * 0.5];
        self.last_vel = vel;
        self.last_local = Some((pos, now));
        let heading = self.heading(ped);
        let model = self.model(ped);
        let health = self.n.call("GET_ENTITY_HEALTH", &[ped[0], ped[1]]).map_or(200, |r| r[0] as u32 as i32).clamp(0, 65535) as u16;
        let mut fl = 0u16;
        if self.flag("IS_PED_SPRINTING", ped) {
            fl |= flags::SPRINTING;
        }
        if self.flag("IS_PED_JUMPING", ped) {
            fl |= flags::JUMPING;
        }
        if self.flag("IS_ENTITY_DEAD", ped) {
            fl |= flags::DEAD;
        }
        if self.stance {
            // Down from the fall until the ragdoll ends; crouched (IS_PED_DUCKING: its name is a
            // guess from the table, not yet seen in a game).
            if self.flag("IS_PED_RAGDOLL", ped) || self.flag("IS_PED_FALLING_OVER", ped) {
                fl |= flags::RAGDOLL;
            } else if self.flag("IS_PED_DUCKING", ped) {
                fl |= flags::CROUCHING;
            }
        }
        let mut vehicle = None;
        let in_vehicle = self.n.call("IS_PED_IN_ANY_VEHICLE", &[ped[0], ped[1], 0, 0, 0]).is_some_and(|r| r[0] & 0xFF != 0);
        if in_vehicle && let Some(r) = self.n.call("GET_VEHICLE_PED_IS_USING", &[ped[0], ped[1], 0]) {
            let v = [r[0], r[1]];
            if v != [0, 0] {
                let seat = self.seat_of(v, ped);
                let vm = self.model(v);
                vehicle = Some(LocalVehicle { entity: v, model: vm, seat });
            }
        }
        let speed = vel.iter().map(|c| c * c).sum::<f32>().sqrt();
        let (weapon, aim) = if self.combat { self.combat_state(ped, heading, &mut fl) } else { (0, [0.0; 3]) };
        let state = PlayerState {
            time_ms: self.uptime_ms() as u32,
            pos,
            heading,
            vel,
            speed,
            model,
            vehicle: 0,
            seat: vehicle.map_or(0, |v| v.seat),
            health,
            flags: fl,
            weapon,
            aim,
        };
        Some(LocalPlayer { ped, state, vehicle })
    }

    fn spawn(&mut self, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32) -> Ticket {
        self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
        let ticket = self.next_ticket;
        if model == 0 {
            self.finished.insert(ticket, SpawnStatus::Failed("no model".into()));
            return ticket;
        }
        self.spawns.push_back(Spawn { ticket, kind, model, pos, heading, job: Job::Queued, tries: 0 });
        ticket
    }

    fn spawn_status(&mut self, ticket: Ticket) -> SpawnStatus {
        if let Some(s) = self.finished.remove(&ticket) {
            return s;
        }
        if self.spawns.iter().any(|s| s.ticket == ticket) { SpawnStatus::Pending } else { SpawnStatus::Failed("unknown request".into()) }
    }

    fn delete(&mut self, entity: GameRef) {
        let mut r = entity;
        self.n.call("SET_ENTITY_AS_MISSION_ENTITY", &[r[0], r[1], 1, 1]);
        let p = std::ptr::addr_of_mut!(r) as u64;
        self.n.call("DELETE_ENTITY", &[p]);
        self.last_pos.remove(&entity);
        self.kinds.remove(&entity);
    }

    fn exists(&mut self, entity: GameRef) -> bool {
        let yes = entity != [0, 0] && self.flag("DOES_ENTITY_EXIST", entity);
        if !yes && entity != [0, 0] && self.gone_told < 40 {
            // Why a replica reads as gone (2026-12-08: only when plugins ran on other OS threads): whether other
            // natives still see it here, and on which OS thread this ran.
            self.gone_told += 1;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetCurrentThreadId() -> u32;
            }
            // SAFETY: a plain query.
            let tid = unsafe { GetCurrentThreadId() };
            let model = self.model(entity);
            let pos = self.coords(entity);
            let dead = self.flag("IS_ENTITY_DEAD", entity);
            let player = self.n.call("PLAYER_PED_ID", &[]).map(|r| [r[0], r[1]]);
            let player_ok = player.is_some_and(|p| self.flag("DOES_ENTITY_EXIST", p));
            ffi::log(&format!(
                "vimp: probe: ref {:x}:{:x} reads as gone on OS thread {tid}; its model {model:#x}, coords {pos:?}, dead {dead}; our own ped {player:x?} exists {player_ok}",
                entity[0], entity[1]
            ));
        }
        yes
    }

    fn entity_pos(&mut self, entity: GameRef) -> Option<[f32; 3]> {
        self.coords(entity)
    }

    fn entity_model(&mut self, entity: GameRef) -> u64 {
        self.model(entity)
    }

    fn drive_ped(&mut self, ped: GameRef, target: &PlayerState, snap: bool) {
        let _ = snap;
        self.set_coords(ped, target.pos);
        self.set_heading(ped, target.heading);
        self.set_velocity(ped, target.vel);
    }

    /// TASK_GO_STRAIGHT_TO_COORD(ped, block): the ped (2 cells) then an 80-byte block (10 cells):
    /// +0x00 target Vector3, +0x10 move blend (f32: 1.0 walk, 2.0 run, 3.0 sprint), +0x14 timeout
    /// ms (i32, -1 none), +0x18 an int flag (0), +0x1C distance (f32, 0.25 typical), +0x20 final
    /// heading (f32, 40000.0 = none), the rest zero. From the game's scripts
    /// (pos, 1.0, 20000, 0.25, 0, 40000.0, call at 64822) and the game's scripts
    /// (sprint 3.0, -1, flag 1, 1.0).
    fn ped_go(&mut self, ped: GameRef, goal: [f32; 3], blend: f32, _target: &PlayerState) {
        let mut a = [0u64; 12];
        a[0] = ped[0];
        a[1] = ped[1];
        a[2] = pack_xy(goal[0], goal[1]);
        a[3] = f2c(goal[2]);
        a[4] = f2c(blend) | (u64::from((-1i32) as u32) << 32);
        a[5] = f2c(0.25) << 32;
        a[6] = f2c(40000.0);
        self.n.call("TASK_GO_STRAIGHT_TO_COORD", &a);
    }

    /// TASK_JUMP(ped, 0): the game's scripts (a ped by reference; a sequence at
    /// the game's scripts passes 1).
    fn ped_jump(&mut self, ped: GameRef) {
        let r = self.n.call("TASK_JUMP", &[ped[0], ped[1], 0]);
        ffi::log(&format!("vimp: a player's copy jumps (TASK_JUMP {})", if r.is_some() { "called" } else { "refused" }));
    }

    /// Down: SET_PED_CAN_RAGDOLL(ped, 1) (a copy is made with ragdoll off), then
    /// TASK_KNOCKED_OUT(ped, -1, 1): down until told otherwise (the duration in ms, -1 open,
    /// as the title's scripts pass it). Up: _TASK_KNOCKED_OUT_SET_DURATION(ped, 0), then
    /// CLEAR_PED_TASKS(ped, 1, 0) and ragdoll off again.
    fn ped_down(&mut self, ped: GameRef, down: bool) {
        if down {
            self.n.call("SET_PED_CAN_RAGDOLL", &[ped[0], ped[1], 1]);
            self.n.call("TASK_KNOCKED_OUT", &[ped[0], ped[1], (-1i64) as u64, 1]);
        } else {
            self.n.call("_TASK_KNOCKED_OUT_SET_DURATION", &[ped[0], ped[1], 0]);
            self.n.call("CLEAR_PED_TASKS", &[ped[0], ped[1], 1, 0]);
            self.n.call("SET_PED_CAN_RAGDOLL", &[ped[0], ped[1], 0]);
        }
    }

    /// Crouch: TASK_DUCK(ped, -1) (open-ended, as the title's scripts pass it); stand: CLEAR_PED_TASKS
    /// (the walk tasks take over again).
    fn ped_crouch(&mut self, ped: GameRef, on: bool) {
        if on {
            self.n.call("TASK_DUCK", &[ped[0], ped[1], (-1i64) as u64]);
        } else {
            self.n.call("CLEAR_PED_TASKS", &[ped[0], ped[1], 1, 0]);
        }
    }

    fn ped_face(&mut self, ped: GameRef, heading: f32) {
        self.set_heading(ped, heading);
    }

    fn place_ped(&mut self, ped: GameRef, target: &PlayerState) {
        self.set_coords(ped, target.pos);
        self.set_heading(ped, target.heading);
    }

    fn entity_rot(&mut self, entity: GameRef) -> Option<[f32; 3]> {
        self.rotation(entity)
    }

    /// From its positions since the last tick (world axes). Not GET_ENTITY_SPEED_VECTOR: what its
    /// second argument means is not known on this build, and a replica car blended from it rocked back
    /// and forth facing the wrong way (2026-12-08, release s; the ghost's car kept -274..693 % of the
    /// velocity set). None the first time (no earlier position).
    fn entity_velocity(&mut self, entity: GameRef) -> Option<[f32; 3]> {
        let p = self.coords(entity)?;
        let first = !self.last_pos.contains_key(&entity);
        let v = self.velocity_of(entity, p);
        (!first && v.iter().all(|c| c.is_finite())).then_some(v)
    }

    /// The rotation first: whether setting it costs the car its speed shows in the `kept` stat.
    fn move_entity(&mut self, entity: GameRef, vel: Option<[f32; 3]>, rot: Option<[f32; 3]>, _target: &EntityState) {
        if let Some(r) = rot {
            self.set_rotation(entity, r);
        }
        if let Some(v) = vel {
            self.set_velocity(entity, v);
        }
    }

    /// SET_ENTITY_ANGULAR_VELOCITY(entity, Vector3): handler 0x3C12E90 reads the same cells as
    /// SET_ENTITY_VELOCITY's and hands the vector straight to the physical (world axes, rad/s).
    fn spin_entity(&mut self, entity: GameRef, w: [f32; 3]) {
        self.n.call("SET_ENTITY_ANGULAR_VELOCITY", &[entity[0], entity[1], pack_xy(w[0], w[1]), f2c(w[2])]);
    }

    /// The title's own steering value (`crate::vehctl`).
    fn steering(&mut self, vehicle: GameRef) -> Option<f32> {
        crate::vehctl::get(vehicle)
    }

    /// The title's own throttle, brake and handbrake (`crate::vehctl`).
    fn pedals(&mut self, vehicle: GameRef) -> Option<[f32; 3]> {
        crate::vehctl::pedals(vehicle)
    }

    /// Written into the title's pedal controls each frame (`crate::vehctl`).
    fn set_pedals(&mut self, vehicle: GameRef, pedals: [f32; 3]) -> bool {
        crate::vehctl::set_pedals(vehicle, pedals)
    }

    /// Written into the title's steering control each frame (`crate::vehctl`), as its driver tasks do.
    fn set_steering(&mut self, vehicle: GameRef, v: f32) -> bool {
        crate::vehctl::set(vehicle, v, false)
    }

    fn steer_entity(&mut self, entity: GameRef, vel: [f32; 3], rot: [f32; 3], _target: &EntityState) {
        self.set_velocity(entity, vel);
        self.set_rotation(entity, rot);
    }

    fn seat_ped(&mut self, ped: GameRef, vehicle: Option<GameRef>, seat: i8) {
        match vehicle {
            Some(v) => {
                self.n.call("SET_PED_INTO_VEHICLE", &[ped[0], ped[1], v[0], v[1], i64::from(seat) as u64]);
            }
            None => {
                self.n.call("CLEAR_PED_TASKS_IMMEDIATELY", &[ped[0], ped[1], 0, 0]);
            }
        }
    }

    /// TASK_ENTER_VEHICLE(ped, vehicle, timeout, seat, speed, flags): its handler (title+0x4BFA020)
    /// reads one argument a cell; the title's scripts pass (20000, seat, 2.0, 1) and (-1, -2, 1.75,
    /// 0x400).
    fn ped_enter(&mut self, ped: GameRef, vehicle: GameRef, seat: i8) -> bool {
        let seat = u64::from(i32::from(seat) as u32);
        self.n.call("TASK_ENTER_VEHICLE", &[ped[0], ped[1], vehicle[0], vehicle[1], 20_000, seat, f2c(2.0), 1]).is_some()
    }

    /// TASK_LEAVE_VEHICLE(ped, vehicle, flags, 16 bytes, 8 bytes, u32): its handler (title+0x44C74A0)
    /// reads one argument a cell; a title script passes (1, 0, 0, 0, 0).
    fn ped_leave(&mut self, ped: GameRef, vehicle: GameRef) -> bool {
        self.n.call("TASK_LEAVE_VEHICLE", &[ped[0], ped[1], vehicle[0], vehicle[1], 1, 0, 0, 0, 0]).is_some()
    }

    fn entity_state(&mut self, entity: GameRef) -> Option<EntityState> {
        let pos = self.coords(entity)?;
        let rot = match self.rotation(entity) {
            Some(r) => r,
            None => [0.0, 0.0, self.heading(entity)],
        };
        let vel = self.velocity_of(entity, pos);
        let vel = self.physics_velocity(entity, vel);
        let health = self.n.call("GET_ENTITY_HEALTH", &[entity[0], entity[1]]).map_or(0, |r| (r[0] as u32 as i32).clamp(0, 65535) as u16);
        let dead = self.flag("IS_ENTITY_DEAD", entity);
        Some(EntityState { time_ms: self.uptime_ms() as u32, pos, rot, vel, health, flags: if dead { entity_flags::DEAD } else { 0 }, ..Default::default() })
    }

    fn drive_entity(&mut self, entity: GameRef, target: &EntityState, snap: bool) {
        let _ = snap;
        self.set_coords(entity, target.pos);
        self.set_heading(entity, target.rot[2]);
        self.set_velocity(entity, target.vel);
    }

    fn health(&mut self, entity: GameRef) -> Option<i32> {
        self.n.call("GET_ENTITY_HEALTH", &[entity[0], entity[1]]).map(|r| r[0] as u32 as i32)
    }

    /// SET_ENTITY_HEALTH(e, health, killer (2 cells), 1, 1): the game's scripts
    /// (0 with a killer) and :101771 (500). A vehicle's death is EXPLODE_VEHICLE(v, 1, 0,
    /// killer): the game's scripts.
    fn set_health(&mut self, entity: GameRef, health: i32, killer: GameRef) {
        let vehicle = self.kinds.get(&entity) == Some(&EntityKind::Vehicle) || self.flag("IS_ENTITY_A_VEHICLE", entity);
        if health <= 0 && vehicle {
            // A guarded replica (guard_replica) dies when its owner's does.
            self.n.call("SET_ENTITY_INVINCIBLE", &[entity[0], entity[1], 0]);
            self.n.call("EXPLODE_VEHICLE", &[entity[0], entity[1], 1, 0, killer[0], killer[1]]);
            return;
        }
        self.n.call("SET_ENTITY_HEALTH", &[entity[0], entity[1], health.max(0) as u32 as u64, killer[0], killer[1], 1, 1]);
    }

    /// IS_ENTITY_DEAD(e): the game's scripts.
    fn is_dead(&mut self, entity: GameRef) -> bool {
        self.flag("IS_ENTITY_DEAD", entity)
    }

    /// HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY(victim, attacker, 1, 1): the game's scripts.
    fn damaged_by(&mut self, victim: GameRef, attacker: GameRef) -> bool {
        self.n.call("HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY", &[victim[0], victim[1], attacker[0], attacker[1], 1, 1]).is_some_and(|r| r[0] & 0xFF != 0)
    }

    /// CLEAR_ENTITY_LAST_DAMAGE_ENTITY(e): the game's scripts.
    fn clear_damage(&mut self, victim: GameRef) {
        self.n.call("CLEAR_ENTITY_LAST_DAMAGE_ENTITY", &[victim[0], victim[1]]);
    }

    /// Peds: APPLY_DAMAGE_TO_PED(ped, damage, bone -1, source ped, 1, weapon):
    /// the game's scripts (1000, -1, source, 1, 0x4C9EF866). Others: their health
    /// less the damage (SET_ENTITY_HEALTH, above).
    fn apply_damage(&mut self, entity: GameRef, kind: EntityKind, amount: i32, attacker: GameRef, weapon: u32) {
        if kind == EntityKind::Ped && self.n.get("APPLY_DAMAGE_TO_PED").is_some() {
            let w = if weapon == 0 { 0x4C9E_F866 } else { weapon };
            self.n.call("APPLY_DAMAGE_TO_PED", &[entity[0], entity[1], amount.max(0) as u64, (-1i64) as u64, attacker[0], attacker[1], 1, u64::from(w)]);
            return;
        }
        if let Some(h) = self.health(entity) {
            self.set_health(entity, h - amount, attacker);
        }
    }

    /// SET_CURRENT_PED_WEAPON(ped, hash, 1, 0, 0, 0, 4): the game's scripts (417
    /// calls in the scripts pass 1 as the third argument). A replica ped that does not own the
    /// weapon may refuse it (GIVE_WEAPON_TO_PED is not in this build's name table).
    fn ped_weapon(&mut self, ped: GameRef, weapon: u32) {
        if weapon == 0 {
            return;
        }
        // Owned first (given), then held once the give is done (pump_gives).
        if !self.give_weapon(ped, weapon) {
            self.n.call("SET_CURRENT_PED_WEAPON", &[ped[0], ped[1], u64::from(weapon), 1, 0, 0, 0, 4]);
        }
    }

    /// SHOOT_SINGLE_BULLET_BETWEEN_COORDS(from, to, damage, 1, weapon, owner ped, 1, -1.0, 0):
    /// the game's scripts (damage 1, weapon 0x3DB03763) and the 24 calls with
    /// (100, 1, 0x2F824957, owner, 1, -1.0, 0). Damage 0 here: the hit is the shooter's.
    fn fire_shot(&mut self, shooter: GameRef, from: [f32; 3], to: [f32; 3], weapon: u32) {
        let w = if weapon == 0 { 0x2F82_4957 } else { weapon };
        self.n.call(
            "SHOOT_SINGLE_BULLET_BETWEEN_COORDS",
            &[pack_xy(from[0], from[1]), f2c(from[2]), pack_xy(to[0], to[1]), f2c(to[2]), 0, 1, u64::from(w), shooter[0], shooter[1], 1, f2c(-1.0), 0],
        );
    }

    fn ped_aim(&mut self, ped: GameRef, at: Option<[f32; 3]>, heading: f32) {
        if at.is_some() {
            self.set_heading(ped, heading);
        }
    }

    /// GET_CLOSEST_PED(xy, z, radius, 0, 1, &ped, 0, 1, 1, 0) -> bool:
    /// the game's scripts. A vehicle: the one that ped is in (see below; not
    /// GET_CLOSEST_VEHICLE, which crashes). Mission entities (scripts', vimp's replicas) and players are skipped
    /// (IS_ENTITY_A_MISSION_ENTITY(e): the game's scripts; IS_PED_A_PLAYER(ped)), and
    /// dead ones.
    fn closest_ambient(&mut self, kind: EntityKind, at: [f32; 3], radius: f32) -> Option<GameRef> {
        let e = match kind {
            EntityKind::Ped => {
                let mut out = [0u64; 4];
                let p = out.as_mut_ptr() as u64;
                let found = self.n.call("GET_CLOSEST_PED", &[pack_xy(at[0], at[1]), f2c(at[2]), f2c(radius), 0, 1, p, 0, 1, 1, 0])?;
                if found[0] & 0xFF == 0 {
                    return None;
                }
                [out[0], out[1]]
            }
            // GET_CLOSEST_VEHICLE crashed the game on both sides of a session (2026-12-08: a null
            // read inside its handler at 0x4A824C0, on the first car probe). A car is instead
            // the one the closest ambient ped is in: parked cars are not found this way.
            EntityKind::Vehicle => {
                let ped = self.closest_ambient(EntityKind::Ped, at, radius)?;
                let (v, _) = self.ped_vehicle(ped)?;
                v
            }
            EntityKind::Object => return None,
        };
        if e == [0, 0] || !self.flag("DOES_ENTITY_EXIST", e) || self.flag("IS_ENTITY_A_MISSION_ENTITY", e) || self.flag("IS_ENTITY_DEAD", e) {
            return None;
        }
        if kind == EntityKind::Ped && self.flag("IS_PED_A_PLAYER", e) {
            return None;
        }
        Some(e)
    }

    /// `world_get_all` (Larp's pool walk), then as [`Self::closest_ambient`]: near a centre first
    /// (GET_ENTITY_COORDS), then not a mission entity, not dead, not a player. Peds and vehicles
    /// only (objects are thousands, each a new script reference). `None` when Larp cannot list
    /// (`SHVI_E_UNSUPPORTED`, remembered) or not now.
    fn ambient_near(&mut self, kind: EntityKind, centres: &[[f32; 3]], radius: f32) -> Option<Vec<GameRef>> {
        let k = match kind {
            EntityKind::Ped => ffi::SHVI_ENTITY_PED,
            EntityKind::Vehicle => ffi::SHVI_ENTITY_VEHICLE,
            EntityKind::Object => return None,
        };
        if !self.lists {
            return None;
        }
        let live = ffi::world_get_all(k, &mut []);
        if live < 0 {
            if live == ffi::SHVI_E_UNSUPPORTED {
                self.lists = false;
                ffi::log("vimp: this Larp cannot list entities (world_get_all): population is found by sampling");
            }
            return None;
        }
        // A few more than counted: more may live by the second call.
        let mut refs = vec![[0u64; 2]; live as usize + 16];
        let n = ffi::world_get_all(k, &mut refs);
        if n < 0 {
            return None;
        }
        refs.truncate((n as usize).min(refs.len()));
        let near = |p: [f32; 3]| centres.iter().any(|c| ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt() <= radius);
        let mut out = Vec::new();
        for e in refs {
            if e == [0, 0] || !self.coords(e).is_some_and(near) {
                continue;
            }
            if !self.flag("DOES_ENTITY_EXIST", e) || self.flag("IS_ENTITY_A_MISSION_ENTITY", e) || self.flag("IS_ENTITY_DEAD", e) {
                continue;
            }
            if kind == EntityKind::Ped && self.flag("IS_PED_A_PLAYER", e) {
                continue;
            }
            out.push(e);
        }
        Some(out)
    }

    fn list_entities(&mut self, kind: EntityKind) -> Option<Vec<GameRef>> {
        let k = match kind {
            EntityKind::Ped => ffi::SHVI_ENTITY_PED,
            EntityKind::Vehicle => ffi::SHVI_ENTITY_VEHICLE,
            // Only listed for `share_props` (thousands, each a new script reference).
            EntityKind::Object => ffi::SHVI_ENTITY_OBJECT,
        };
        if !self.lists {
            return None;
        }
        // One walk of the pool into a buffer sized from the last count (a count first, then the
        // listing, walked it twice); again, bigger, only when it has grown past the buffer.
        let i = match kind {
            EntityKind::Ped => 0,
            EntityKind::Vehicle => 1,
            EntityKind::Object => 2,
        };
        let mut refs = vec![[0u64; 2]; self.list_cap[i]];
        let mut n = ffi::world_get_all(k, &mut refs);
        if n >= 0 && n as usize > refs.len() {
            refs = vec![[0u64; 2]; n as usize + 64];
            n = ffi::world_get_all(k, &mut refs);
        }
        if n < 0 {
            if n == ffi::SHVI_E_UNSUPPORTED {
                self.lists = false;
                ffi::log("vimp: this Larp cannot list entities (world_get_all): population is found by sampling");
            }
            return None;
        }
        self.list_cap[i] = (n as usize + 64).max(64);
        refs.truncate((n as usize).min(refs.len()));
        refs.retain(|e| *e != [0, 0]);
        Some(refs)
    }

    fn is_ambient_near(&mut self, e: GameRef, kind: EntityKind, centres: &[[f32; 3]], radius: f32) -> bool {
        let near = |p: [f32; 3]| centres.iter().any(|c| ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt() <= radius);
        if !self.flag("DOES_ENTITY_EXIST", e) || !self.coords(e).is_some_and(near) {
            return false;
        }
        if self.flag("IS_ENTITY_A_MISSION_ENTITY", e) || self.flag("IS_ENTITY_DEAD", e) {
            return false;
        }
        !(kind == EntityKind::Ped && self.flag("IS_PED_A_PLAYER", e))
    }

    /// The density multipliers at 0 for this frame, as the title's scripts do:
    /// _SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME(0), SET_SCENARIO_PED_DENSITY_MULTIPLIER_
    /// THIS_FRAME(f) the game's scripts, SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME(0),
    /// SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME(0), SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_
    /// THIS_FRAME(0) (40, 42 and 12 calls with 0 in the scripts).
    fn suppress_population(&mut self) {
        if !self.density_told {
            // Which of them this build has (a missing one is skipped without a word): the first
            // thing to read when a follower still sees its own traffic.
            self.density_told = true;
            let names = [
                "_SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME",
                "SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME",
                "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
                "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
                "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME",
            ];
            let found: Vec<String> = names.iter().map(|&n| format!("{n} {}", if self.n.get(n).is_some() { "yes" } else { "MISSING" })).collect();
            ffi::log(&format!("vimp: population: showing another game's; density natives: {}", found.join(", ")));
        }
        let zero = f2c(0.0);
        self.n.call("_SET_AMBIENT_PED_DENSITY_MULTIPLIER_THIS_FRAME", &[zero]);
        self.n.call("SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME", &[zero]);
        self.n.call("SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", &[zero]);
        self.n.call("SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", &[zero]);
        self.n.call("SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", &[zero]);
    }

    /// IS_PED_IN_ANY_VEHICLE(ped, 0, 0, 1): the game's scripts;
    /// GET_VEHICLE_PED_IS_USING(ped, 0): :27313; the driver from GET_PED_IN_VEHICLE_SEAT(v, -1).
    fn ped_vehicle(&mut self, ped: GameRef) -> Option<(GameRef, i8)> {
        let inside = self.n.call("IS_PED_IN_ANY_VEHICLE", &[ped[0], ped[1], 0, 0, 1]).is_some_and(|r| r[0] & 0xFF != 0);
        if !inside {
            return None;
        }
        let r = self.n.call("GET_VEHICLE_PED_IS_USING", &[ped[0], ped[1], 0])?;
        let v = [r[0], r[1]];
        if v == [0, 0] {
            return None;
        }
        let seat = self.seat_of(v, ped);
        Some((v, seat))
    }

    /// GET_PED_IN_VEHICLE_SEAT(v, -1) -> ped (as vimp's local player code calls it).
    fn vehicle_driver(&mut self, vehicle: GameRef) -> Option<GameRef> {
        let r = self.n.call("GET_PED_IN_VEHICLE_SEAT", &[vehicle[0], vehicle[1], (-1i64) as u64])?;
        let d = [r[0], r[1]];
        (d != [0, 0]).then_some(d)
    }

    /// Larp's `world_get_all` vehicle listing (references are the engine's own, one per entity
    /// for its life), then near a centre (GET_ENTITY_COORDS), alive, its model, and the driver's
    /// seat (GET_PED_IN_VEHICLE_SEAT(v, -1)). Scripts' cars are kept in: the protagonist's own car
    /// parked at the same spot in both games is the likeliest twin. Rare (a car's first sight), so
    /// one listing a call.
    fn vehicles_near(&mut self, at: &[[f32; 3]], radius: f32) -> Vec<NearVehicle> {
        let Some(all) = self.list_entities(EntityKind::Vehicle) else { return Vec::new() };
        let mut out = Vec::new();
        for e in all {
            let Some(pos) = self.coords(e) else { continue };
            if !at.iter().any(|c| dist3(*c, pos) <= radius) {
                continue;
            }
            if !self.flag("DOES_ENTITY_EXIST", e) || self.flag("IS_ENTITY_DEAD", e) {
                continue;
            }
            let model = self.model(e);
            if model == 0 {
                continue;
            }
            let driven = self.vehicle_driver(e).is_some();
            out.push(NearVehicle { entity: e, model, pos, driven });
        }
        out
    }

    /// GET_VEHICLE_MAX_NUMBER_OF_PASSENGERS(v), then IS_VEHICLE_SEAT_FREE(v, seat) from seat 0.
    fn free_seat(&mut self, v: GameRef) -> Option<i8> {
        let max = self.n.call("GET_VEHICLE_MAX_NUMBER_OF_PASSENGERS", &[v[0], v[1]])?[0] as u32 as i32;
        (0..max.clamp(0, 15) as i8).find(|&seat| self.n.call("IS_VEHICLE_SEAT_FREE", &[v[0], v[1], i64::from(seat) as u64]).is_some_and(|r| r[0] & 0xFF != 0))
    }

    /// SET_ENTITY_AS_MISSION_ENTITY(v, 1, 1), as for vimp's own spawns, unless a script holds it
    /// already (IS_ENTITY_A_MISSION_ENTITY: the protagonist's car stays its script's).
    fn adopt_vehicle(&mut self, vehicle: GameRef) {
        if !self.flag("IS_ENTITY_A_MISSION_ENTITY", vehicle) {
            self.n.call("SET_ENTITY_AS_MISSION_ENTITY", &[vehicle[0], vehicle[1], 1, 1]);
        }
        self.kinds.insert(vehicle, EntityKind::Vehicle);
    }

    /// SET_ENTITY_INVINCIBLE(v, on): as `tame` sets it on peds.
    fn guard_replica(&mut self, vehicle: GameRef, on: bool) {
        self.n.call("SET_ENTITY_INVINCIBLE", &[vehicle[0], vehicle[1], u64::from(on)]);
    }

    /// SET_VEHICLE_STEER_BIAS(v, f32): the game's scripts (0.25) and :168488 (-0.25).
    fn steer_wheels(&mut self, vehicle: GameRef, bias: f32) {
        self.n.call("SET_VEHICLE_STEER_BIAS", &[vehicle[0], vehicle[1], f2c(bias.clamp(-1.0, 1.0))]);
    }

    /// SET_VEHICLE_ENGINE_ON(v, 1, 1, 0): the game's scripts.
    /// Engine, lights, full beam, siren and horn, as far as this build can read them: the engine
    /// from GET_IS_VEHICLE_ENGINE_RUNNING, lights and full beam from their state flags (FLAG_SET),
    /// the siren from IS_VEHICLE_SIREN_ON, the horn from the driver pressing it.
    fn vehicle_switches(&mut self, v: GameRef) -> (u16, u16) {
        let (mut on, mut known) = (0u16, 0u16);
        let yes = |r: [u64; 4]| r[0] & 0xFF != 0;
        for (flag, bit) in [(FLAG_HEADLIGHTS, vehicle_flags::LIGHTS), (FLAG_FULLBEAM, vehicle_flags::HIGH_BEAMS)] {
            if let Some(r) = self.n.call_hash(FLAG_SET, &[v[0], v[1], u64::from(flag)]) {
                known |= bit;
                if yes(r) {
                    on |= bit;
                }
            }
        }
        if let Some(r) = self.n.call_hash(ENGINE_RUNNING, &[v[0], v[1]]) {
            known |= vehicle_flags::ENGINE;
            if yes(r) {
                on |= vehicle_flags::ENGINE;
            }
        }
        if let Some(r) = self.n.call("IS_VEHICLE_SIREN_ON", &[v[0], v[1]]) {
            known |= vehicle_flags::SIREN;
            if yes(r) {
                on |= vehicle_flags::SIREN;
            }
        }
        // No driver: nobody holds the horn (said, so a replica's horn stops when its driver gets out).
        if self.n.has_hash(PRESSING_HORN) {
            known |= vehicle_flags::HORN;
            if let Some(d) = self.vehicle_driver(v)
                && self.n.call_hash(PRESSING_HORN, &[d[0], d[1]]).is_some_and(yes)
            {
                on |= vehicle_flags::HORN;
            }
        }
        (on, known)
    }

    fn engine_on(&mut self, vehicle: GameRef) {
        self.n.call("SET_VEHICLE_ENGINE_ON", &[vehicle[0], vehicle[1], 1, 1, 0]);
    }

    // ---- vehicle details (vimp_client::vehicle, RageCoop's design). Only fields this build's
    // native-names.txt has both a reader and a writer for, layouts from the title's scripts:
    // - lock: GET_VEHICLE_DOOR_LOCK_STATUS(v) -> int (compared with 3 and 7 in the scripts);
    //   SET_VEHICLE_DOORS_LOCKED(v, status) (the scripts pass 1, 2, 3, 5 most);
    // - windows: IS_VEHICLE_WINDOW_INTACT(v, i) (0..3); REMOVE_VEHICLE_WINDOW(v, i) (0..3): a
    //   broken window is taken out (there is no SMASH_VEHICLE_WINDOW in the table);
    // - doors: _IS_VEHICLE_DOOR_BROKEN(v, i), IS_VEHICLE_DOOR_FULLY_OPEN(v, i);
    //   SET_VEHICLE_DOOR_BROKEN(v, i, 1), SET_VEHICLE_DOOR_OPEN(v, i, 0, 0),
    //   SET_VEHICLE_DOOR_SHUT(v, i, 0) (no GET_VEHICLE_DOOR_ANGLE_RATIO: fully open or not);
    // - tyres: IS_VEHICLE_TYRE_BURST(v, i, 0); SET_VEHICLE_TYRE_BURST(v, i, 0, 1000.0),
    //   SET_VEHICLE_TYRE_FIXED(v, i) (wheels 0, 1, 4, 5 in the scripts);
    // - health: GET/SET_VEHICLE_BODY_HEALTH, _ENGINE_HEALTH, _PETROL_TANK_HEALTH (floats; the
    //   scripts set body and engine to 0..1, the tank to 1000.0); a repair: SET_VEHICLE_FIXED(v).
    // - looks (paint, neon, tint, styling): recipes per category, carlook.rs.
    // - switches (vehicle_switches): engine, lights, full beam, siren and horn, partly by hash.
    // Not synced, no pair in the table: colours (GET_VEHICLE_COLOURS only), mods
    // (SET_VEHICLE_MOD_KIT only), plate text, livery (neither); indicators (setter only).
    // Writers run only on vehicles another player owns: replicas vimp made and holds as its own
    // mission entities (a car of ours someone else now drives keeps its maker's script).

    fn vehicle_detail(&mut self, v: GameRef) -> Option<VehicleDetail> {
        let mut d = VehicleDetail::default();
        if let Some(r) = self.n.call("GET_VEHICLE_DOOR_LOCK_STATUS", &[v[0], v[1]]) {
            d.has |= detail::LOCK;
            d.lock = (r[0] as u32).min(255) as u8;
        }
        if DAMAGE_READERS.iter().all(|n| self.n.get(n).is_some()) {
            d.has |= detail::DAMAGE;
            let yes = |r: Option<[u64; 4]>| r.is_some_and(|r| r[0] & 0xFF != 0);
            for i in WINDOWS {
                if !yes(self.n.call("IS_VEHICLE_WINDOW_INTACT", &[v[0], v[1], u64::from(i)])) {
                    d.windows_broken |= 1 << i;
                }
            }
            for i in DOORS {
                if yes(self.n.call("_IS_VEHICLE_DOOR_BROKEN", &[v[0], v[1], u64::from(i)])) {
                    d.doors_broken |= 1 << i;
                } else if yes(self.n.call("IS_VEHICLE_DOOR_FULLY_OPEN", &[v[0], v[1], u64::from(i)])) {
                    d.doors_open |= 1 << i;
                }
            }
            for i in TYRES {
                if yes(self.n.call("IS_VEHICLE_TYRE_BURST", &[v[0], v[1], u64::from(i), 0])) {
                    d.tyres_burst |= 1 << i;
                }
            }
        }
        for (name, bit) in [("GET_VEHICLE_BODY_HEALTH", detail::BODY_HEALTH), ("GET_VEHICLE_ENGINE_HEALTH", detail::ENGINE_HEALTH), ("GET_VEHICLE_PETROL_TANK_HEALTH", detail::PETROL_HEALTH)] {
            let Some(h) = self.n.call(name, &[v[0], v[1]]).map(|r| c2f(r[0])).filter(|h| h.is_finite()) else { continue };
            d.has |= bit;
            match bit {
                detail::BODY_HEALTH => d.body_health = h,
                detail::ENGINE_HEALTH => d.engine_health = h,
                _ => d.petrol_health = h,
            }
        }
        if let Some(looks) = self.car_looks.read(&mut self.n, v, Instant::now()) {
            d.has |= detail::LOOKS;
            d.looks = looks;
        }
        (d.has != 0).then_some(d)
    }

    fn vehicle_op(&mut self, v: GameRef, op: &VehicleOp) {
        let (a, b) = (v[0], v[1]);
        match *op {
            VehicleOp::Lock(s) => {
                self.n.call("SET_VEHICLE_DOORS_LOCKED", &[a, b, u64::from(s)]);
            }
            VehicleOp::BreakWindow(i) => {
                self.n.call("REMOVE_VEHICLE_WINDOW", &[a, b, u64::from(i)]);
            }
            VehicleOp::BreakDoor(i) => {
                self.n.call("SET_VEHICLE_DOOR_BROKEN", &[a, b, u64::from(i), 1]);
            }
            VehicleOp::OpenDoor(i) => {
                self.n.call("SET_VEHICLE_DOOR_OPEN", &[a, b, u64::from(i), 0, 0]);
            }
            VehicleOp::ShutDoor(i) => {
                self.n.call("SET_VEHICLE_DOOR_SHUT", &[a, b, u64::from(i), 0]);
            }
            VehicleOp::BurstTyre(i) => {
                self.n.call("SET_VEHICLE_TYRE_BURST", &[a, b, u64::from(i), 0, f2c(1000.0)]);
            }
            VehicleOp::FixTyre(i) => {
                self.n.call("SET_VEHICLE_TYRE_FIXED", &[a, b, u64::from(i)]);
            }
            VehicleOp::Repair => {
                self.n.call("SET_VEHICLE_FIXED", &[a, b]);
            }
            VehicleOp::BodyHealth(h) => {
                self.n.call("SET_VEHICLE_BODY_HEALTH", &[a, b, f2c(h)]);
            }
            VehicleOp::EngineHealth(h) => {
                self.n.call("SET_VEHICLE_ENGINE_HEALTH", &[a, b, f2c(h)]);
            }
            VehicleOp::PetrolHealth(h) => {
                self.n.call("SET_VEHICLE_PETROL_TANK_HEALTH", &[a, b, f2c(h)]);
            }
            VehicleOp::Look { category, recipe } => {
                self.car_looks.apply(&mut self.n, v, category, recipe, Instant::now());
            }
            VehicleOp::Switch { flag: vehicle_flags::ENGINE, on } => {
                self.n.call("SET_VEHICLE_ENGINE_ON", &[a, b, u64::from(on), 1, 0]);
            }
            // SET_VEHICLE_LIGHTS(v, 2) on, (v, 1) off (0x58E01F0: 2 requests the headlights flag
            // set, 1 cleared); SET_VEHICLE_FULLBEAM(v, on).
            VehicleOp::Switch { flag: vehicle_flags::LIGHTS, on } => {
                self.n.call("SET_VEHICLE_LIGHTS", &[a, b, if on { 2 } else { 1 }]);
            }
            VehicleOp::Switch { flag: vehicle_flags::HIGH_BEAMS, on } => {
                self.n.call("SET_VEHICLE_FULLBEAM", &[a, b, u64::from(on)]);
            }
            VehicleOp::Switch { flag: vehicle_flags::SIREN, on } => {
                self.n.call_hash(SET_SIREN, &[a, b, u64::from(on)]);
            }
            VehicleOp::Switch { flag: vehicle_flags::HORN, on } => {
                if on {
                    self.horns.insert(v, Instant::now() - HORN_AGAIN);
                    self.sound_horns();
                } else if self.horns.remove(&v).is_some() {
                    self.n.call_hash(STOP_HORN, &[a, b]);
                }
            }
            // No native on this build (see above): never sent by a VI game either.
            VehicleOp::Switch { .. } | VehicleOp::Colours(_) | VehicleOp::Mod { .. } | VehicleOp::Plate(_) | VehicleOp::Livery(_) => {}
        }
    }

    // ---- time and weather (`world_sync = 1`)

    /// GET_CLOCK_HOURS() / GET_CLOCK_MINUTES(): the game's scripts;
    /// GET_CLOCK_SECONDS(): the game's scripts.
    fn clock(&mut self) -> Option<(u8, u8, u8)> {
        let h = self.n.call("GET_CLOCK_HOURS", &[])?[0] as u32;
        let m = self.n.call("GET_CLOCK_MINUTES", &[])?[0] as u32;
        let s = self.n.call("GET_CLOCK_SECONDS", &[]).map_or(0, |r| r[0] as u32);
        if h > 23 || m > 59 {
            return None;
        }
        Some((h as u8, m as u8, (s % 60) as u8))
    }

    /// SET_CLOCK_TIME(h, m, s, 0): the game's scripts (20, 0, 0, 0) and
    /// the game's scripts (variables, 0).
    fn set_clock(&mut self, hours: u8, minutes: u8, seconds: u8) {
        self.n.call("SET_CLOCK_TIME", &[u64::from(hours % 24), u64::from(minutes % 60), u64::from(seconds % 60), 0]);
    }

    /// PAUSE_CLOCK(paused, 0): the game's scripts (1, 0) and
    /// the game's scripts (0, 0).
    fn pause_clock(&mut self, paused: bool) {
        self.n.call("PAUSE_CLOCK", &[u64::from(paused), 0]);
    }

    /// GET_CURR_WEATHER_STATE(&prev, &next, &blend): three pointers to cells, the hashes stored
    /// as i32 and the blend as f32 the game's scripts.
    fn weather(&mut self) -> Option<(u32, u32, f32)> {
        let mut out = [0u64; 3];
        let p = out.as_mut_ptr() as u64;
        self.n.call("GET_CURR_WEATHER_STATE", &[p, p + 8, p + 16])?;
        Some((out[0] as u32, out[1] as u32, c2f(out[2]).clamp(0.0, 1.0)))
    }

    /// At once: SET_WEATHER_TYPE(hash, 1, 1, 0, 0.0, 0, 1) the game's scripts.
    /// Over time: SET_WEATHER_TYPE(hash, 1, 1, 1, seconds, 0, 1) the game's scripts,
    /// 30 s; the parameters read in the game's scripts.
    fn set_weather(&mut self, weather: u32, transition_s: f32) {
        let over = transition_s > 0.0;
        self.n.call("SET_WEATHER_TYPE", &[u64::from(weather), 1, 1, u64::from(over), f2c(if over { transition_s } else { 0.0 }), 0, 1]);
    }

    /// _SET_WEATHER_TYPE_FROZEN(1) after an instant set the game's scripts,
    /// (0) before a change over time (:58563-58564, SET_WEATHER_TYPE(hash, 0, 1, 1, 20.0, 0, 1)).
    fn freeze_weather(&mut self, frozen: bool) {
        self.n.call("_SET_WEATHER_TYPE_FROZEN", &[u64::from(frozen)]);
    }

    /// The scripts' own restore: PAUSE_CLOCK(0, 0) (as above); CLEAR_WEATHER_TYPE_PERSIST(),
    /// CLEAR_OVERRIDE_WEATHER(), _SET_WEATHER_TYPE_FROZEN(0) the game's scripts.
    fn worn_look(&mut self, ped: GameRef) -> Option<Vec<u64>> {
        self.read_worn(ped)
    }

    fn apply_look(&mut self, ped: GameRef, items: &[u64]) {
        self.dresser.push(ped, items);
    }

    fn release_world(&mut self) {
        self.n.call("PAUSE_CLOCK", &[0, 0]);
        self.n.call("CLEAR_WEATHER_TYPE_PERSIST", &[]);
        self.n.call("CLEAR_OVERRIDE_WEATHER", &[]);
        self.n.call("_SET_WEATHER_TYPE_FROZEN", &[0]);
    }

    /// GET_PLAYER_WANTED_LEVEL(player ped).
    fn wanted_level(&mut self) -> Option<u8> {
        let ped = self.ped()?;
        let r = self.n.call("GET_PLAYER_WANTED_LEVEL", &[ped[0], ped[1]])?;
        Some((r[0] as u32).min(255) as u8)
    }

    /// CLEAR_PLAYER_WANTED_LEVEL(player ped).
    fn clear_wanted(&mut self) {
        if let Some(ped) = self.ped() {
            self.n.call("CLEAR_PLAYER_WANTED_LEVEL", &[ped[0], ped[1]]);
        }
    }

    /// BLIP_ADD_FOR_ENTITY(style, entity, 0xEA2BE367, 0, 0, 0, 1), with the style and arguments
    /// the title's scripts give an entity blip.
    fn blip_entity(&mut self, e: GameRef) -> Option<GameRef> {
        let r = self.n.call("BLIP_ADD_FOR_ENTITY", &[0xFFFF_FFFF_811F_9939, e[0], e[1], 0xFFFF_FFFF_EA2B_E367, 0, 0, 0, 1])?;
        (r[0] as u32 != 0).then_some([r[0], 0])
    }

    /// BLIP_ADD_FOR_COORDS(style 0x1857A152, xy, z), the scripts' destination blip.
    fn blip_coords(&mut self, p: [f32; 3]) -> Option<GameRef> {
        let r = self.n.call("BLIP_ADD_FOR_COORDS", &[0x1857_A152, pack_xy(p[0], p[1]), f2c(p[2])])?;
        (r[0] as u32 != 0).then_some([r[0], 0])
    }

    /// REMOVE_BLIP(&blip).
    fn remove_blip(&mut self, blip: GameRef) {
        let mut cell = [blip[0], 0u64];
        let p = cell.as_mut_ptr() as u64;
        self.n.call("REMOVE_BLIP", &[p]);
    }

    /// A listed object near `at` that is a mission entity (a script's or a trainer's spawn, not
    /// the map's), not one vimp made, not attached to anything (a weapon, a phone) and alive.
    fn is_own_prop_near(&mut self, e: GameRef, at: [f32; 3], radius: f32) -> bool {
        if self.kinds.contains_key(&e) || !self.flag("DOES_ENTITY_EXIST", e) || !self.coords(e).is_some_and(|c| dist3(c, at) <= radius) {
            return false;
        }
        self.flag("IS_ENTITY_A_MISSION_ENTITY", e) && !self.flag("IS_ENTITY_ATTACHED", e) && !self.flag("IS_ENTITY_DEAD", e)
    }

    fn teleport_local(&mut self, pos: [f32; 3], heading: f32) {
        let Some(ped) = self.ped() else { return };
        self.n.call("SET_ENTITY_COORDS", &[ped[0], ped[1], pack_xy(pos[0], pos[1]), f2c(pos[2]), 0, 0, 0, 0, f2c(0.0)]);
        if !heading.is_nan() {
            self.set_heading(ped, heading);
        }
        self.last_local = None;
    }

    fn show_menu(&mut self, text: Option<&str>) {
        let Some(l) = ffi::larp() else { return };
        match text {
            Some(t) => {
                let c = CString::new(t.replace('\0', " ")).unwrap_or_default();
                // SAFETY: a NUL-terminated panel text; Larp copies it.
                unsafe { (l.menu_show)(c.as_ptr().cast(), 46, 0) };
                self.menu_shown = true;
            }
            None if self.menu_shown => {
                // SAFETY: Larp's own call.
                unsafe { (l.menu_hide)() };
                self.menu_shown = false;
            }
            None => {}
        }
    }

    fn show_hud(&mut self, text: Option<&str>) {
        let Some(l) = ffi::larp() else { return };
        match text {
            Some(t) => {
                let c = CString::new(t.replace('\0', " ")).unwrap_or_default();
                // SAFETY: as show_menu.
                unsafe { (l.hud_show)(c.as_ptr().cast(), 52) };
                self.hud_shown = true;
            }
            None if self.hud_shown => {
                // SAFETY: Larp's own call.
                unsafe { (l.hud_hide)() };
                self.hud_shown = false;
            }
            None => {}
        }
    }

    /// vimp's menu, chat and pages are keyboard-only: with Larp's `hold_keys` (version 5) only
    /// the keyboard is kept from the game, so typing does not move the player and a controller
    /// keeps playing; older Larps hold all input.
    fn hold_input(&mut self, on: bool) {
        // Off is said once, on the change: other plugins' menus hold input too.
        if !on && !self.holding {
            return;
        }
        self.holding = on;
        if let Some(l) = ffi::larp() {
            // SAFETY: Larp's own calls; said every tick while on.
            match l.hold_keys_fn() {
                Some(hold_keys) => unsafe { hold_keys(i32::from(on)) },
                None => unsafe { (l.hold_input)(i32::from(on)) },
            }
        }
    }

    fn invoke(&mut self, hash: u64, args: &[u64]) -> [u64; 4] {
        ffi::call(hash, args)
    }

    fn native_exists(&mut self, hash: u64) -> bool {
        ffi::exists(hash)
    }

    fn log(&mut self, line: &str) {
        ffi::log(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_results() {
        let mut t = [0u64; 8];
        let p = t.as_ptr() as u64;
        assert_eq!(LarpGame::task_result(p), Ok(None));
        t[2] = 5 << 16;
        assert_eq!(LarpGame::task_result(t.as_ptr() as u64), Err(()), "finished, nothing made");
        t[5] = 0x1234;
        t[6] = 0x99;
        assert_eq!(LarpGame::task_result(t.as_ptr() as u64), Ok(Some([0x1234, 0x99])));
        assert_eq!(LarpGame::task_result(0), Err(()));
    }

    #[test]
    fn spawns_fail_cleanly_without_larp() {
        let mut g = LarpGame::new();
        let t = g.spawn(EntityKind::Vehicle, 0x4A10_7770_FE63_D53A, [0.0; 3], 0.0);
        assert_eq!(g.spawn_status(t), SpawnStatus::Pending);
        g.pump_spawns();
        assert!(matches!(g.spawn_status(t), SpawnStatus::Failed(_)));
        let t0 = g.spawn(EntityKind::Ped, 0, [0.0; 3], 0.0);
        assert!(matches!(g.spawn_status(t0), SpawnStatus::Failed(_)));
        assert!(g.local_player().is_none(), "no host: no player");
    }
}

fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}
