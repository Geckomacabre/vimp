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
use std::time::{Duration, Instant};

use vimp_client::{Game, GameRef, LocalPlayer, LocalVehicle, SpawnStatus, Ticket, VehicleOp};
use vimp_client::combat;
use vimp_client::vehicle::NearVehicle;
use vimp_proto::{EntityKind, EntityState, PlayerState, VehicleDetail, detail, entity_flags, flags, vehicle_flags};
use vimp_script::natives::{c2f, f2c, pack_xy, sdk_hash, vec_of};

use crate::carlook::{self, CarLooks};
use crate::ffi;
use crate::{bag, gadget, gadget_use, hitcheck, pedguard, pending, shoot};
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
/// The story players' models: Lucia (female rig) and Jason (male rig).
const LUCIA: u64 = 0x6B13_B6B4_3F95_9856; // player_story000_00
const JASON: u64 = 0xFBF1_DAE4_1545_B75D; // player_story000_01
/// The unarmed weapon the scripts use (a copy whose player put the weapon away holds it), when
/// _GET_DEFAULT_UNARMED_WEAPON_HASH(ped) cannot say.
const UNARMED: u32 = 0x5595_784F;
/// The cop relationship group's hash (GET_PED_RELATIONSHIP_GROUP_HASH): police (ReVIved-MP A116).
const REL_GROUP_COP: u32 = 0xA49E_591C;
/// NPC outfit reads made with a crash marker file kept (`npc_outfit`).
const NPC_OUTFIT_MARKED: u32 = 50;
/// _GET_DEFAULT_UNARMED_WEAPON_HASH(ped) -> hash (unnamed in this build's table).
const DEFAULT_UNARMED: u64 = 0x12D1_91DE_F700_EF66;
/// SET_IK_TARGET's part for the right arm (1 the head's look-at, 3 the left arm).
const IK_ARM_R: u64 = 4;
/// Where a pointing arm aims: this far along the camera (m).
const POINT_RANGE: f32 = 1000.0;

/// The ammo a give asks for (+0x1C, mode 1: this many). A count above 0 asks for that much of the
/// item's ammo, and the game refuses an item that has none: the gadgets (rod, binoculars,
/// flashlight) ended "given" yet not owned with 9999 (2026-12-09). They are asked with -1, no
/// ammo, as the title's scripts give them to their own peds; guns get 9999.
fn give_ammo(weapon: u32) -> u32 {
    if gadget::is_gadget(weapon) { u32::MAX } else { 9999 }
}

/// Whether an ended give was a refusal by the game: it finished, the copy is there and does
/// not have the item. A timeout, a gone copy or an unknown answer is not.
fn gadget_refused_by(finished: bool, exists: bool, has: Option<bool>) -> bool {
    finished && exists && has == Some(false)
}

/// The give wrapper's cells: the ped (2), the 48-byte give request by value (weapon +0x10, ammo
/// mode 1 at +0x18, ammo +0x1C by item kind ([`give_ammo`]), slot 0xE4DF46D5 at +0x24, equip
/// +0x28: 1 in hand, 0 stowed), token 0, the task type.
fn give_args(ped: GameRef, weapon: u32, equip: bool) -> [u64; 13] {
    let mut b = [0u8; 48];
    b[0x10..0x14].copy_from_slice(&weapon.to_le_bytes());
    b[0x18..0x1C].copy_from_slice(&1u32.to_le_bytes());
    b[0x1C..0x20].copy_from_slice(&give_ammo(weapon).to_le_bytes());
    b[0x24..0x28].copy_from_slice(&0xE4DF_46D5u32.to_le_bytes());
    b[0x28..0x2C].copy_from_slice(&u32::from(equip).to_le_bytes());
    let mut a = [0u64; 13];
    a[0] = ped[0];
    a[1] = ped[1];
    for i in 0..6 {
        a[2 + i] = u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap_or([0; 8]));
    }
    a[9] = 0xF80;
    a
}

/// SET_CURRENT_PED_WEAPON(ped, weapon, 1 at once, attach point 0 the hand, 0, 0, 4): how the
/// game's own scripts put a weapon in the story partner's hand when he joins a fight.
fn hold_args(ped: GameRef, weapon: u32) -> [u64; 8] {
    [ped[0], ped[1], u64::from(weapon), 1, 0, 0, 0, 4]
}

/// _HIDE_PED_WEAPONS(ped, 2, 1 at once): with the unarmed weapon held first, how the scripts
/// put both story characters' weapons away by hash (4 cells).
fn holster_args(ped: GameRef) -> [u64; 4] {
    [ped[0], ped[1], 2, 1]
}

/// SET_PED_CURRENT_WEAPON_VISIBLE(ped, visible, deselect, 0): 5 cells in this build (the one
/// script use hides: 0, 1, 0). Shown again with 1, 0, 0.
fn weapon_visible_args(ped: GameRef, visible: bool) -> [u64; 5] {
    [ped[0], ped[1], u64::from(visible), u64::from(!visible), 0]
}

/// _SET_PED_WEAPON_ATTACH_POINT_VISIBILITY(ped, point, 1): the attach points the scripts show
/// on the protagonists after a scene (0, 2, 3, 9, 10) and on armed guards they set up (7, 8,
/// 9, 10). 0 is the hand; the others are places on the body a carried weapon sits.
const BODY_POINTS: [u64; 7] = [0, 2, 3, 7, 8, 9, 10];
fn attach_visible_args(ped: GameRef, point: u64) -> [u64; 4] {
    [ped[0], ped[1], point, 1]
}

/// The attach points read back after a loadout: the hand, then the body places the scripts
/// read on the protagonists with GET_CURRENT_PED_WEAPON(ped, &hash, point, 1).
const READ_POINTS: [u64; 5] = [0, 2, 3, 9, 10];
/// Called by hash (their names are only guesses in this build's table): _HIDE_PED_WEAPONS,
/// _SET_PED_WEAPON_ATTACH_POINT_VISIBILITY, _IS_PED_CURRENT_WEAPON_HOLSTERED.
const HIDE_PED_WEAPONS: u64 = 0x21C3_9C13_0333_7791;
const ATTACH_POINT_VISIBILITY: u64 = 0xA3F3_68F3_981D_E533;
const IS_WEAPON_HOLSTERED: u64 = 0x272E_FAD1_4226_3DCA;
/// A copy's hand is read back this long after it was to draw or put a weapon away.
const WEAPON_CHECK_AFTER: Duration = Duration::from_millis(1500);
/// Most hand read-backs logged in a session.
const WEAPON_CHECK_LOGS: u32 = 200;

/// PLAY_ENTITY_SCRIPTED_ANIM's parameter block for the held point (0x90 bytes as the scripts
/// fill it, room to spare): dictionary +0x08, clip +0x0C, start phase +0x10, rate +0x14 (0 holds
/// the pose), weight +0x18, filter +0x1C, blend in/out +0x20/+0x24 (s), duration +0x28 (-1),
/// anim flags +0x38 (no loop), task flags +0x40 (1: secondary, so the legs keep walking), +0x48
/// 1 << 15 (with a secondary task on a walking ped), +0x50 -1.0, +0x89 1 (a held pose).
fn point_params(dict: u32, clip: u32) -> [u8; 0xA0] {
    let mut b = [0u8; 0xA0];
    let mut put = |off: usize, v: &[u8]| b[off..off + v.len()].copy_from_slice(v);
    put(0x08, &dict.to_le_bytes());
    put(0x0C, &clip.to_le_bytes());
    put(0x10, &POINT_HOLD_PHASE.to_le_bytes());
    put(0x14, &0.0f32.to_le_bytes());
    put(0x18, &1.0f32.to_le_bytes());
    put(0x1C, &UPPERBODY_FILTER.to_le_bytes());
    put(0x20, &POINT_BLEND_IN.to_le_bytes());
    put(0x24, &POINT_BLEND_OUT.to_le_bytes());
    put(0x28, &(-1i32).to_le_bytes());
    put(0x38, &0u64.to_le_bytes());
    put(0x40, &1u64.to_le_bytes());
    put(0x48, &(1u64 << 15).to_le_bytes());
    put(0x50, &(-1.0f32).to_le_bytes());
    put(0x89, &[1]);
    b
}

/// The game's own pointing gesture for a ped (dictionary, clip): Jason's and Lucia's own, else
/// the common male or female one.
fn point_clip(model: u64, male: bool) -> (&'static str, &'static str) {
    match model {
        JASON => ("gameplay@gestures@amb@jason@standing", "j_neutr_point_frontmid_r_001"),
        LUCIA => ("gameplay@gestures@amb@lucia@standing", "lu_neutr_point_frontmid_r_001"),
        _ if male => ("gameplay@gestures@amb@male@common@silent@standing", "m_pos_point_frontmid_r_001"),
        _ => ("gameplay@gestures@amb@female@common@silent@standing", "f_cheer_point_fronthigh_r_001"),
    }
}
/// The gesture as the scripts play a player's own: a secondary task (the legs keep walking)
/// through the upper body filter, blended in and out in seconds.
const UPPERBODY_FILTER: u32 = 0x35B1_D869; // joaat("upperbody_filter")
const POINT_BLEND_IN: f32 = 0.15;
const POINT_BLEND_OUT: f32 = 0.125;
/// Where in the one-shot gesture the arm is out (0..1): held there (rate 0) while the key is.
const POINT_HOLD_PHASE: f32 = 0.4;
const POINT_CHECK: std::time::Duration = std::time::Duration::from_millis(250);
const POINT_LOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(8);
/// Most weapon gives running at once (each pins a task; Larp holds few pins).
const GIVES_AT_ONCE: usize = 1; // 4 at once: only the first of a loadout stuck, every time (2026-12-09)

/// What asking for a weapon give did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Give {
    /// Asked: it ends in `pump_gives`.
    Started,
    /// Given before (or being given).
    Had,
    /// Not now: tried again later.
    Later,
    /// This larp cannot give.
    Off,
}
/// A copy's parts the task code reads (`pedguard`; None: not known).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TaskParts {
    tasks: Option<bool>,
    give: Option<bool>,
}

impl TaskParts {
    /// The task part is not known missing (the item natives and task queries read it).
    fn has_tasks(self) -> bool {
        self.tasks != Some(false)
    }
    /// No part a task give reads is known missing.
    fn may_give(self) -> bool {
        self.has_tasks() && self.give != Some(false)
    }
}

const HORN_MS: u64 = 1500;
/// A car's unchanged fitted list goes in its detail again this often.
const FITTED_RESEND: Duration = Duration::from_secs(5);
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

/// A copy's loadout being given (`stow_weapons`).
struct Stowing {
    left: std::collections::HashSet<u32>,
    asked: usize,
    failed: Vec<u32>,
}

/// A ped's pointing gesture (`ped_point`).
struct Point {
    dict: u32,
    clip: u32,
    started: bool,
    since: Instant,
    checked: Instant,
    /// Where the arm points (world).
    at: [f32; 3],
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
    /// Fitted item lists: owned cars' as last read (read again after a few seconds), and replicas
    /// being fitted with their owner's.
    fitted_read: HashMap<GameRef, (Instant, Option<Vec<u32>>)>,
    /// The list last put in a car's detail, and when: sent again only when it changed or every
    /// [`FITTED_RESEND`] (it is ~650 bytes; a lost one is made good by the next).
    fitted_sent: HashMap<GameRef, (Instant, Vec<u32>)>,
    fits: carlook::Fits,
    /// Hits others reported on peds we own, looked at once their bullet had time to land.
    hits: hitcheck::Checks,
    /// NPC copies dressed from their original's outfit asset; whether NPC outfits are shared
    /// (`npc_outfits`), whether reading one was found to have stopped the game (its marker file
    /// left), and how many were read.
    outfits: bag::Bags,
    pub npc_outfits: bool,
    /// `aim_pose`: an aiming copy is given the game's aiming task, not only turned (unconfirmed).
    pub aim_pose: bool,
    /// `aim_task` (on unless 0): an aiming copy raises its weapon (or binoculars, flashlight) at
    /// its player's aim with the game's weapon task (`shoot`), ahead of `aim_pose`.
    pub aim_task: bool,
    /// `fire_task` (off unless 1): a copy's shot is fired by the weapon task with the copy's own
    /// weapon (recoil, flash) in place of vimp's bullet. Its bullets are real here: they can hurt
    /// on top of the shooter's reported hit.
    pub fire_task: bool,
    /// Copies' last fire task (the aim is not given again meanwhile), whether a copy has its
    /// task part (looked up under the script lock: kept a while), and what was logged once.
    fired: HashMap<GameRef, Instant>,
    task_part: HashMap<GameRef, (TaskParts, Instant)>,
    aim_task_told: bool,
    muzzle_told: u8,
    /// Gadget use: the local player's reads, and each copy's wish and what was applied.
    gadget_local: gadget_use::Local,
    gadget_copies: gadget_use::Copies,
    /// `car_fitted`: send the local car's fitted list (under the script lock: froze the game up to 1 s, so off).
    pub car_fitted: bool,
    /// `jack_guard` (on unless 0): [`Game::entering`] answers; off, it never does.
    pub jack_guard: bool,
    /// Health changes left out on peds without a health part (logged at 1, 2, 4, ...).
    no_health_part: u64,
    /// `health_guard` (on unless 0): the health part is looked up before a ped's health changes.
    pub health_guard: bool,
    /// `npc_down` (on unless 0): a ped of ours that is down is sent as down (IS_PED_RAGDOLL).
    pub npc_down: bool,
    /// `teleport_wait` (on unless 0): a long `/tp` holds the player until the ground is loaded.
    pub teleport_wait: bool,
    /// `npc_scare` (on unless 0): [`Game::scare_peds`] tells peds to run; off, it does nothing.
    pub npc_scare: bool,
    /// Peds told to run lately, and when (each at most once in 15 s).
    scared: HashMap<GameRef, Instant>,
    /// Copies holding the aiming task: where they aim and when it was given.
    aims: HashMap<GameRef, ([f32; 3], Instant)>,
    npc_outfit_off: bool,
    npc_outfit_reads: u32,
    /// The bag reading was found to have stopped the game last time (its marker file was left).
    bag_off: bool,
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
    /// Gadgets the game refused to give a copy (the give finished, the copy did not have it):
    /// shown as props from then on, without asking again.
    gadget_refused: std::collections::HashSet<u32>,
    /// The weapon each copy is to hold (its player's; UNARMED put away): a give ending for it
    /// puts it in the hand, any other give leaves the hand as it is.
    held: HashMap<GameRef, u32>,
    /// Loadout gives waiting for a free slot (at most GIVES_AT_ONCE run), and per copy the
    /// loadout being given: weapons still to end, how many asked, the ones that failed.
    stow_queue: VecDeque<(GameRef, u32)>,
    stowing: HashMap<GameRef, Stowing>,
    /// Copies whose hand is to be read back (and logged): ped, the weapon it was to hold (0: put
    /// away), when.
    weapon_checks: Vec<(GameRef, u32, Instant)>,
    weapon_check_logs: u32,
    /// Copies whose hand and body points are to be read back after their loadout ended, and when.
    body_checks: Vec<(GameRef, Instant)>,
    /// _HIDE_PED_WEAPONS was found missing (logged once).
    hide_missing_told: bool,
    /// `body_weapons` (on unless 0): a copy's body attach points are shown when its loadout ends.
    pub body_weapons: bool,
    /// `weapon_hide` (off unless 1): a copy put away also hides the weapon in its hand; the
    /// copies so hidden, shown again when they draw.
    pub weapon_hide: bool,
    hidden: std::collections::HashSet<GameRef>,
    /// Peds pointing (`ped_point`): the gesture to play, whether it was started, when it was last
    /// checked to still play.
    pointing: HashMap<GameRef, Point>,
    /// Copies told to jump: when, the height then, and which task (0 TASK_JUMP, 1 TASK_CLIMB), to see
    /// whether they left the ground (TASK_JUMP was called but the copy stayed standing, 2026-12-09).
    jumps: Vec<(GameRef, Instant, f32, u8)>,
    /// VI Menu's `vimenu_menu_open` export, looked up once (None: not loaded or too old).
    vimenu_open: Option<Option<unsafe extern "C" fn() -> i32>>,
    point_replay_told: bool,
    /// The local ped standing on another player's vehicle (a boat's deck): ragdoll off meanwhile.
    steadied: bool,
    steady_told: bool,
    /// The density natives found or not, logged once (`suppress_population`).
    density_told: bool,
    /// Cars vimp made and when they appeared: checked once [`pending::SETTLE`] later to have left
    /// the title's table of new vehicles (see `pending`).
    fresh_cars: Vec<(GameRef, Instant)>,
    /// The table: most entries seen, when last read, a vehicle request waiting for room (logged
    /// once a wait), cars of ours taken off it.
    pending_max: u32,
    pending_read: Option<Instant>,
    pending_waiting: bool,
    pending_drops: u32,
    /// An object listing skipped for the reference pool (logged once).
    refs_told: bool,
    /// `bag_sync = 1`: a carried bag is read from the local player and put on others' copies.
    pub bag_sync: bool,
    bags: bag::Bags,
    /// The local player's bag as last read, and when.
    bag_read: Option<(Instant, Option<bag::AssetRef>)>,
    /// `gadget_props` (on unless 0): a copy whose player holds the fishing rod, binoculars or
    /// flashlight shows it as a prop in its right hand (see `gadget`).
    pub gadget_props: bool,
    gadgets: gadget::GadgetProps,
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
            fitted_read: HashMap::new(),
            fitted_sent: HashMap::new(),
            bag_off: false,
            fits: carlook::Fits::default(),
            hits: hitcheck::Checks::default(),
            outfits: bag::Bags::outfits(),
            npc_outfits: false,
            aim_pose: false,
            aim_task: true,
            fire_task: false,
            fired: HashMap::new(),
            task_part: HashMap::new(),
            aim_task_told: false,
            muzzle_told: 0,
            gadget_local: gadget_use::Local::default(),
            gadget_copies: HashMap::new(),
            car_fitted: false,
            jack_guard: true,
            no_health_part: 0,
            npc_scare: true,
            health_guard: true,
            teleport_wait: true,
            npc_down: true,
            scared: HashMap::new(),
            aims: HashMap::new(),
            npc_outfit_off: false,
            npc_outfit_reads: 0,
            horns: HashMap::new(),
            given: std::collections::HashSet::new(),
            giving: Vec::new(),
            held_logged: 0,
            give_retry: Vec::new(),
            give_off: false,
            gadget_refused: std::collections::HashSet::new(),
            held: HashMap::new(),
            stow_queue: VecDeque::new(),
            stowing: HashMap::new(),
            weapon_checks: Vec::new(),
            weapon_check_logs: 0,
            body_checks: Vec::new(),
            hide_missing_told: false,
            body_weapons: true,
            weapon_hide: false,
            hidden: std::collections::HashSet::new(),
            pointing: HashMap::new(),
            jumps: Vec::new(),
            vimenu_open: None,
            point_replay_told: false,
            steadied: false,
            steady_told: false,
            density_told: false,
            fresh_cars: Vec::new(),
            pending_max: 0,
            pending_read: None,
            pending_waiting: false,
            pending_drops: 0,
            refs_told: false,
            bag_sync: false,
            bags: bag::Bags::default(),
            bag_read: None,
            gadget_props: true,
            gadgets: gadget::GadgetProps::default(),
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
    /// right after): the game's scripts. Unarmed: 0.
    /// The weapon in a ped's hand, 0 unarmed.
    fn weapon_in_hand(&mut self, ped: GameRef) -> u32 {
        let mut out = [0u64; 4];
        let p = out.as_mut_ptr() as u64;
        let w = match self.n.call("GET_CURRENT_PED_WEAPON", &[ped[0], ped[1], p, 0, 0]) {
            Some(_) => out[0] as u32,
            None => 0,
        };
        // Unarmed reads as the unarmed weapon's hash: sent as 0 (the copies put theirs away).
        if w == UNARMED || w == self.unarmed(ped) { 0 } else { w }
    }

    fn current_weapon(&mut self, ped: GameRef) -> u32 {
        let w = self.weapon_in_hand(ped);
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
        self.camera_ray(heading, 60.0)
    }

    /// `dist` m along the gameplay camera (GET_GAMEPLAY_CAM_COORD / GET_GAMEPLAY_CAM_ROT(2), as
    /// `aim_point`); `heading` (the player's) settles the rotation's unit.
    fn camera_ray(&mut self, heading: f32, dist: f32) -> Option<[f32; 3]> {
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
        Some([cam[0] + d[0] * dist, cam[1] + d[1] * dist, cam[2] + d[2] * dist])
    }

    /// The local player's weapon, aim and shooting flags.
    fn combat_state(&mut self, ped: GameRef, heading: f32, fl: &mut u16) -> (u32, [f32; 3]) {
        let weapon = self.current_weapon(ped);
        let player = self.player_index();
        // IS_PLAYER_FREE_AIMING(player): the game's scripts; with
        // IS_PED_AIMING_FROM_COVER(ped) (:29931) and IS_PED_SHOOTING(ped) (:29935) beside it.
        let mut aiming = player.is_some_and(|p| self.n.call("IS_PLAYER_FREE_AIMING", &[p]).is_some_and(|r| r[0] & 0xFF != 0))
            || self.flag("IS_PED_AIMING_FROM_COVER", ped);
        // The gadget in hand: binoculars raised are aiming with them; the flashlight lit goes as
        // LIGHT_ON (its beam where the aim is).
        let used = self.gadget_use(ped, weapon, aiming);
        if weapon == gadget::BINOCULARS && used.raised {
            aiming = true;
        }
        if weapon == gadget::FLASHLIGHT && used.light {
            *fl |= flags::LIGHT_ON;
        }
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

    /// The local player's gadget use, read at most every [`gadget_use::READ_EVERY`] (the last
    /// read in between); a change is logged.
    fn gadget_use(&mut self, ped: GameRef, weapon: u32, aiming: bool) -> gadget_use::Use {
        let now = Instant::now();
        if !self.gadget_local.due(now) {
            return self.gadget_local.now;
        }
        let mut u = gadget_use::Use::default();
        if weapon == gadget::BINOCULARS {
            let up = self.n.call_hash(gadget_use::IS_AIM_RAISED, &[ped[0], ped[1]]).is_some_and(|r| r[0] & 0xFF != 0);
            u.raised = up || aiming;
        }
        if weapon == gadget::FLASHLIGHT
            && let Some(o) = self.weapon_object(ped)
        {
            u.light = self.n.call_hash(gadget_use::IS_LIGHT_ON, &[o[0], o[1]]).is_some_and(|r| r[0] & 0xFF != 0);
        }
        u.item_state = self.n.call_hash(gadget_use::ITEM_STATE, &[ped[0], ped[1]]).map_or(0, |r| r[0] as u32);
        let item = if u.item_state != 0 { self.n.call_hash(gadget_use::ITEM_ID, &[ped[0], ped[1], 1]).map_or(0, |r| r[0] as u32) } else { 0 };
        if let Some(line) = self.gadget_local.update(now, weapon, u, item) {
            ffi::log(&format!("{line} (sent)"));
        }
        u
    }

    /// The weapon object in a ped's hand (GET_CURRENT_PED_WEAPON_ENTITY_INDEX(ped, 0)).
    fn weapon_object(&mut self, ped: GameRef) -> Option<GameRef> {
        let r = self.n.call_hash(gadget_use::WEAPON_ENTITY, &[ped[0], ped[1], 0])?;
        let o = [r[0], r[1]];
        (o != [0, 0]).then_some(o)
    }

    /// Where a copy's bullet starts: the muzzle bone of the weapon in its hand, else just ahead
    /// of that weapon toward `to`; with the weapon object for the bullet to pass. None: no
    /// weapon object (the caller keeps its own start).
    fn muzzle(&mut self, shooter: GameRef, to: [f32; 3]) -> Option<([f32; 3], GameRef)> {
        let o = self.weapon_object(shooter)?;
        let bone = self.n.call_hash(shoot::BONE_INDEX_BY_NAME, &[o[0], o[1], u64::from(shoot::GUN_MUZZLE)]).map_or(-1, |r| r[0] as u32 as i32);
        let at = if bone >= 0 {
            self.n.call_hash(shoot::BONE_POSITION, &[o[0], o[1], bone as u32 as u64]).map(|r| vec_of(&r)).filter(|p| *p != [0.0; 3])
        } else {
            None
        };
        let from_bone = at.is_some();
        let at = match at {
            Some(p) => p,
            None => shoot::ahead_of(self.coords(o)?, to, 0.3),
        };
        if !at.iter().all(|c| c.is_finite()) || at == [0.0; 3] {
            return None;
        }
        let kind = if from_bone { 1 } else { 2 };
        if self.muzzle_told & kind == 0 {
            self.muzzle_told |= kind;
            ffi::log(&format!(
                "vimp: a copy's bullet leaves its weapon {} (weapon object {:#x})",
                if from_bone { "at the muzzle bone (gun_muzzle)" } else { "0.3 m ahead of the weapon (no muzzle bone)" },
                o[0]
            ));
        }
        Some((at, o))
    }

    /// A bullet from a copy's weapon: from its muzzle, passing its own weapon, else as before.
    fn copy_bullet(&mut self, shooter: GameRef, from: [f32; 3], to: [f32; 3], weapon: u32, damage: i32) {
        let w = if weapon == 0 { 0x2F82_4957 } else { weapon };
        let dmg = damage.max(0) as u64;
        if shooter != [0, 0]
            && let Some((m, o)) = self.muzzle(shooter, to)
            && self.n.has_hash(shoot::BULLET_IGNORING)
        {
            self.n.call_hash(
                shoot::BULLET_IGNORING,
                &[pack_xy(m[0], m[1]), f2c(m[2]), pack_xy(to[0], to[1]), f2c(to[2]), dmg, 1, u64::from(w), shooter[0], shooter[1], 1, f2c(-1.0), 0, o[0], o[1], 0, 0],
            );
            return;
        }
        self.n.call(
            "SHOOT_SINGLE_BULLET_BETWEEN_COORDS",
            &[pack_xy(from[0], from[1]), f2c(from[2]), pack_xy(to[0], to[1]), f2c(to[2]), dmg, 1, u64::from(w), shooter[0], shooter[1], 1, f2c(-1.0), 0],
        );
    }

    /// A copy's task parts (`pedguard`): looked up under the script lock, so kept 5 s, an
    /// unknown answer too.
    fn task_parts(&mut self, ped: GameRef) -> TaskParts {
        if let Some((t, at)) = self.task_part.get(&ped)
            && at.elapsed() < Duration::from_secs(5)
        {
            return *t;
        }
        let t = TaskParts {
            tasks: pedguard::has(ped, &pedguard::TASKS),
            give: [&pedguard::TASK_GIVE_A, &pedguard::TASK_GIVE_B].iter().map(|p| pedguard::has(ped, p)).fold(Some(true), |acc, h| match (acc, h) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            }),
        };
        if self.task_part.len() > 256 {
            self.task_part.clear();
        }
        self.task_part.insert(ped, (t, Instant::now()));
        t
    }

    /// TASK_SHOOT_WITH_WEAPON with a parameter block (see `shoot`).
    fn weapon_task(&mut self, ped: GameRef, mode: u32, at: [f32; 3], duration_ms: i32, pattern: u32) -> bool {
        let mut block = shoot::params(mode, at, duration_ms, pattern);
        let p = block.as_mut_ptr() as u64;
        self.n.call_hash(shoot::TASK_SHOOT_WITH_WEAPON, &[ped[0], ped[1], p]).is_some()
    }

    /// Copies' gadget use, applied at most every [`gadget_use::APPLY_EVERY`] each: the
    /// flashlight's light set on each new weapon object, the item state while one is wanted.
    fn pump_gadget_use(&mut self) {
        if self.gadget_copies.is_empty() {
            return;
        }
        let now = Instant::now();
        let due: Vec<GameRef> = self.gadget_copies.iter().filter(|(_, c)| c.due(now)).map(|(p, _)| *p).collect();
        for ped in due {
            if !self.exists(ped) {
                self.gadget_copies.remove(&ped);
                continue;
            }
            let Some(mut c) = self.gadget_copies.get(&ped).copied() else { continue };
            c.checked = Some(now);
            if c.weapon == gadget::FLASHLIGHT
                && let Some(o) = self.weapon_object(ped)
            {
                let was = self.n.call_hash(gadget_use::IS_LIGHT_ON, &[o[0], o[1]]).map(|r| r[0] & 0xFF != 0);
                let first = c.light_to_set(o);
                let drifted = c.drifted(o, was);
                if let Some(on) = first.or(drifted.then_some(c.light)) {
                    self.n.call_hash(gadget_use::SET_LIGHT, &[o[0], o[1], u64::from(on)]);
                    let reads = self.n.call_hash(gadget_use::IS_LIGHT_ON, &[o[0], o[1]]).map(|r| r[0] & 0xFF != 0);
                    c.lit_on = Some((o, on));
                    if first.is_some() || !c.drift_told {
                        c.drift_told |= first.is_none();
                        ffi::log(&format!(
                            "vimp: gadget use: a player's copy flashlight {}{} (weapon object {:#x}; reads {})",
                            if on { "lit" } else { "dark" },
                            if first.is_some() { "" } else { " again (the game had turned it back)" },
                            o[0],
                            reads.map_or("unknown", |r| if r { "lit" } else { "dark" })
                        ));
                    }
                }
            }
            if c.item_pending(now) && !self.task_parts(ped).has_tasks() {
                // The item natives read the task part unchecked: a simplified far ped has none.
                if !c.item_told {
                    c.item_told = true;
                    ffi::log(&format!("vimp: gadget use: a player's copy has no task part now: item state {:#010x} not applied", c.item_state));
                }
            } else if c.item_pending(now) {
                let running = self.n.call_hash(gadget_use::ITEM_RUNNING, &[ped[0], ped[1], 0]).is_some_and(|r| r[0] & 0xFF != 0);
                if running {
                    self.n.call_hash(gadget_use::SET_ITEM_STATE, &gadget_use::set_item_args(ped, c.item_state));
                    let read = self.n.call_hash(gadget_use::ITEM_STATE, &[ped[0], ped[1]]).map_or(0, |r| r[0] as u32);
                    c.item_applied = c.item_state;
                    ffi::log(&format!(
                        "vimp: gadget use: a player's copy item state {:#010x} applied (weapon {:#010x}; reads {read:#010x})",
                        c.item_state, c.weapon
                    ));
                } else if !c.item_told {
                    c.item_told = true;
                    ffi::log(&format!(
                        "vimp: gadget use: a player's copy runs no item interaction: item state {:#010x} not applied (weapon {:#010x})",
                        c.item_state, c.weapon
                    ));
                }
            } else if c.item_state == 0 {
                c.item_applied = 0;
            }
            self.gadget_copies.insert(ped, c);
        }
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
        if self.bag_sync {
            let Self { bags, dresser, n, .. } = self;
            let mut exists = |p: GameRef| n.call("DOES_ENTITY_EXIST", &[p[0], p[1]]).is_some_and(|r| r[0] & 0xFF != 0);
            bags.pump(&mut exists, &|p| dresser.working_on(p), &|p| dresser.dressed_at.get(&p).copied());
        }
        self.pump_gadgets();
        self.pump_gives();
        self.pump_weapon_checks();
        self.pump_points();
        self.pump_gadget_use();
        self.pump_jumps();
        self.pump_pending();
        self.pump_hits();
        if self.npc_outfits {
            let Self { outfits, n, .. } = self;
            let mut exists = |p: GameRef| n.call("DOES_ENTITY_EXIST", &[p[0], p[1]]).is_some_and(|r| r[0] & 0xFF != 0);
            outfits.pump(&mut exists, &|_| false, &|_| None);
        }
    }

    /// Reported hits whose [`hitcheck::CHECK_AFTER`] has passed: a ped the bullet (or the damage
    /// command) did not hurt by at least half is set to its health less the damage, or killed.
    fn pump_hits(&mut self) {
        if self.hits.is_empty() {
            return;
        }
        for c in self.hits.due(Instant::now()) {
            if !self.flag("DOES_ENTITY_EXIST", c.ped) {
                continue;
            }
            let dead = self.flag("IS_ENTITY_DEAD", c.ped);
            let Some(now) = self.health(c.ped) else { continue };
            match hitcheck::verdict(c.before, now, c.amount, dead) {
                hitcheck::Verdict::Landed => self.hits.landed += 1,
                v => {
                    self.hits.forced += 1;
                    let to = if let hitcheck::Verdict::Set(h) = v { h } else { 0 };
                    self.set_health(c.ped, to, c.killer);
                    if self.hits.forced.is_power_of_two() {
                        ffi::log(&format!(
                            "vimp: a reported hit of {} did not take ({} -> {now}): health set to {to}; {} landed by themselves, {} set",
                            c.amount, c.before, self.hits.landed, self.hits.forced
                        ));
                    }
                }
            }
        }
    }

    /// Cars vimp made that the title has not finished (see `pending`): each is looked at once,
    /// [`pending::SETTLE`] after it appeared, and taken off the table if it is still there. The
    /// table's size is read every few seconds and a new high logged.
    fn pump_pending(&mut self) {
        if self.pending_read.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(5)) {
            self.pending_read = Some(Instant::now());
            if let Some(p) = pending::vehicles() {
                let n = p.ids.len() as u32;
                if n > self.pending_max && n >= 10 {
                    ffi::log(&format!("vimp: {n} new vehicles unfinished in the game's table (of {})", p.capacity));
                }
                self.pending_max = self.pending_max.max(n);
            }
        }
        if self.fresh_cars.is_empty() {
            return;
        }
        let due: Vec<GameRef> = self.fresh_cars.iter().filter(|c| c.1.elapsed() >= pending::SETTLE).map(|c| c.0).collect();
        self.fresh_cars.retain(|c| c.1.elapsed() < pending::SETTLE);
        for car in due {
            if pending::check(car, true) == Some(true) {
                self.pending_drops += 1;
                if self.pending_drops <= 20 {
                    ffi::log(&format!(
                        "vimp: a car vimp made was still in the game's table of unfinished vehicles {} s on; taken off ({} so far)",
                        pending::SETTLE.as_secs(),
                        self.pending_drops
                    ));
                }
            }
        }
    }

    /// 350 ms after a copy is told to jump: did it rise? If TASK_JUMP left it on the ground,
    /// TASK_CLIMB (the game's jump-or-vault) is tried once; each outcome is logged.
    fn pump_jumps(&mut self) {
        if self.jumps.is_empty() {
            return;
        }
        let due: Vec<_> = self.jumps.iter().copied().filter(|j| j.1.elapsed() >= std::time::Duration::from_millis(350)).collect();
        self.jumps.retain(|j| j.1.elapsed() < std::time::Duration::from_millis(350));
        for (ped, _, z0, task) in due {
            let Some(z) = self.entity_pos(ped).map(|p| p[2]) else { continue };
            let rose = z - z0;
            let name = if task == 0 { "TASK_JUMP" } else { "TASK_CLIMB" };
            if rose > 0.25 {
                ffi::log(&format!("vimp: a player's copy jumped with {name} (rose {rose:.2} m)"));
            } else if task == 0 {
                ffi::log(&format!("vimp: a player's copy stayed down after TASK_JUMP (rose {rose:.2} m); trying TASK_CLIMB"));
                let r = self.n.call("TASK_CLIMB", &[ped[0], ped[1], 0]);
                if r.is_some() {
                    self.jumps.push((ped, Instant::now(), z, 1));
                }
            } else {
                ffi::log(&format!("vimp: a player's copy stayed down after TASK_CLIMB too (rose {rose:.2} m)"));
            }
        }
    }

    /// HAS_PED_GOT_WEAPON(ped, weapon, -1, 0) -> bool, as the scripts check one weapon of their
    /// own table (None: this build lacks it).
    fn has_weapon(&mut self, ped: GameRef, weapon: u32) -> Option<bool> {
        self.n.call("HAS_PED_GOT_WEAPON", &[ped[0], ped[1], u64::from(weapon), (-1i64) as u64, 0]).map(|r| r[0] & 0xFF != 0)
    }

    /// A ped's unarmed weapon: _GET_DEFAULT_UNARMED_WEAPON_HASH(ped), else the scripts' UNARMED.
    fn unarmed(&mut self, ped: GameRef) -> u32 {
        self.n.call_hash(DEFAULT_UNARMED, &[ped[0], ped[1]]).map(|r| r[0] as u32).filter(|&w| w != 0).unwrap_or(UNARMED)
    }

    /// Pointing peds: the gesture is played once its dictionary is in, and again whenever it has
    /// stopped (a walk task, a weapon change) while the ped is still to point.
    fn pump_points(&mut self) {
        if self.pointing.is_empty() {
            return;
        }
        let now = Instant::now();
        let peds: Vec<GameRef> = self.pointing.keys().copied().collect();
        for ped in peds {
            let Some(p) = self.pointing.get(&ped) else { continue };
            let (dict, clip, started, since, checked) = (p.dict, p.clip, p.started, p.since, p.checked);
            if now.duration_since(checked) < POINT_CHECK {
                continue;
            }
            if !self.flag("DOES_ENTITY_EXIST", ped) {
                self.pointing.remove(&ped);
                continue;
            }
            if let Some(p) = self.pointing.get_mut(&ped) {
                p.checked = now;
            }
            if !started {
                let loaded = self.n.call("HAS_ANIM_DICT_LOADED", &[u64::from(dict)]).is_some_and(|r| r[0] & 0xFF != 0);
                if loaded {
                    self.play_point(ped, dict, clip);
                    if let Some(p) = self.pointing.get_mut(&ped) {
                        p.started = true;
                    }
                } else if now.duration_since(since) > POINT_LOAD_WAIT {
                    self.pointing.remove(&ped);
                    ffi::log(&format!("vimp: point: gesture {dict:#010x}/{clip:#010x} did not load"));
                }
            } else if !self.playing_anim(ped, dict, clip) {
                if !self.point_replay_told {
                    // Once: a held gesture that reads as not playing is played again (every 250 ms).
                    self.point_replay_told = true;
                    ffi::log(&format!("vimp: point: gesture {dict:#010x}/{clip:#010x} stopped playing; played again"));
                }
                self.play_point(ped, dict, clip);
            }
        }
    }

    /// PLAY_ENTITY_SCRIPTED_ANIM(ped, &params), the 0x90-byte block as the scripts fill it:
    /// dictionary +0x08, clip +0x0C, start phase +0x10, rate +0x14 (0 holds the pose), weight
    /// +0x18, filter +0x1C, blend in/out +0x20/+0x24 (s), duration +0x28 (-1), anim flags +0x38,
    /// task flags +0x40 (1: secondary), +0x48 1 << 15 (with a secondary task on a walking ped),
    /// +0x50 -1.0, +0x89 1 (a held pose). The gesture is held with the arm out.
    fn play_point(&mut self, ped: GameRef, dict: u32, clip: u32) {
        let b = point_params(dict, clip);
        self.n.call("PLAY_ENTITY_SCRIPTED_ANIM", &[ped[0], ped[1], b.as_ptr() as u64]);
    }

    /// SET_IK_TARGET(ped, IK_ARM_R, no entity (the position is the world's), bone -1, at (xy
    /// packed, z), 0, blend in -1, blend out -1 (the game's)): the pointing arm reaches toward
    /// `at`, for this frame.
    fn aim_arm(&mut self, ped: GameRef, at: [f32; 3]) {
        let def = (-1i64) as u64;
        self.n.call("SET_IK_TARGET", &[ped[0], ped[1], IK_ARM_R, 0, 0, def, pack_xy(at[0], at[1]), f2c(at[2]), 0, def, def]);
    }

    /// IS_ENTITY_PLAYING_ANIM(ped, dict, clip, 1) (unknown: taken as playing).
    fn playing_anim(&mut self, ped: GameRef, dict: u32, clip: u32) -> bool {
        self.n.call("IS_ENTITY_PLAYING_ANIM", &[ped[0], ped[1], u64::from(dict), u64::from(clip), 1]).is_none_or(|r| r[0] & 0xFF != 0)
    }

    /// STOP_ANIM_TASK(ped, dict, clip, blend out s): the secondary task first, as the gesture is.
    fn stop_point(&mut self, ped: GameRef, dict: u32, clip: u32) {
        self.n.call("STOP_ANIM_TASK", &[ped[0], ped[1], u64::from(dict), u64::from(clip), f2c(POINT_BLEND_OUT)]);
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

    /// Finished weapon gives: the pin goes back, the give is checked, and the weapon the copy is to
    /// hold is put in its hand. Queued loadout gives start while fewer than GIVES_AT_ONCE run.
    fn pump_gives(&mut self) {
        for (ped, weapon, tries) in std::mem::take(&mut self.give_retry) {
            if self.giving.len() >= GIVES_AT_ONCE {
                // No free slot: waits, its tries not counted.
                self.give_retry.push((ped, weapon, tries));
                continue;
            }
            if self.give_weapon(ped, weapon) == Give::Started {
                continue;
            }
            // Failed again: give_weapon queued it anew (tries 0); keep the count, up to 20 tries.
            if let Some(i) = self.give_retry.iter().position(|r| r.0 == ped && r.1 == weapon) {
                if tries + 1 >= 20 {
                    self.give_retry.remove(i);
                    self.given.remove(&(ped, weapon));
                    self.stow_ended(ped, weapon, false);
                    self.gadget_fallback(ped, weapon, "its give could not start in 20 tries");
                } else {
                    self.give_retry[i].2 = tries + 1;
                }
            }
        }
        while self.giving.len() < GIVES_AT_ONCE
            && let Some((ped, weapon)) = self.stow_queue.pop_front()
        {
            if !self.flag("DOES_ENTITY_EXIST", ped) {
                self.stow_ended(ped, weapon, false);
                continue;
            }
            match self.give_weapon(ped, weapon) {
                Give::Started => {}
                // The script thread is not ready: it is in give_retry; the rest wait their turn.
                Give::Later => break,
                Give::Had => self.stow_ended(ped, weapon, true),
                Give::Off => self.stow_ended(ped, weapon, false),
            }
        }
        if self.giving.is_empty() {
            return;
        }
        let mut done = Vec::new();
        self.giving.retain(|&(ped, weapon, task, pin, since)| {
            let finished = crate::look::task_done(task);
            if finished || since.elapsed() > GIVE_WAIT {
                crate::look::unpin(pin);
                done.push((ped, weapon, finished));
                false
            } else {
                true
            }
        });
        for (ped, weapon, finished) in done {
            // A copy that is gone, or a give the game let go of without making the weapon.
            let exists = self.flag("DOES_ENTITY_EXIST", ped);
            let has = if exists { self.has_weapon(ped, weapon) } else { None };
            let ok = exists && has != Some(false);
            ffi::log(&format!(
                "vimp: weapons: give of {weapon:#010x} to a player's copy {}: {}",
                if finished { "finished" } else { "timed out (5 s)" },
                match (exists, has) {
                    (false, _) => "the copy is gone",
                    (true, Some(true)) => "it has the weapon",
                    (true, Some(false)) => "it does not have the weapon",
                    (true, None) => "whether it has it is unknown (no HAS_PED_GOT_WEAPON)",
                }
            ));
            if !ok {
                self.given.remove(&(ped, weapon));
            }
            self.stow_ended(ped, weapon, ok);
            if gadget::is_gadget(weapon) {
                if ok {
                    ffi::log(&format!("vimp: gadget: {weapon:#010x} given to a player's copy for real (no prop)"));
                } else {
                    if gadget_refused_by(finished, exists, has) && self.gadget_refused.insert(weapon) {
                        ffi::log(&format!("vimp: gadget: the game refused {weapon:#010x} to a player's copy: copies show it as a prop from now on"));
                    }
                    if exists {
                        self.gadget_fallback(ped, weapon, if finished { "the game did not give it" } else { "its give timed out" });
                    }
                }
            }
            // The hand: the copy's player's weapon (a stowed give may have taken it), or put away
            // again as the scripts put the story characters' weapons away.
            if let Some(&h) = self.held.get(&ped)
                && (h == weapon || ok)
            {
                if self.is_unarmed(ped, h) {
                    self.put_away(ped, h);
                } else {
                    self.n.call("SET_CURRENT_PED_WEAPON", &hold_args(ped, h));
                    if h == weapon {
                        // The draw that waited for this give: its hand is read back now.
                        self.check_hand(ped, h);
                    }
                }
            }
        }
    }

    /// Whether `w` is no weapon: 0, the scripts' unarmed hash, or the ped's own unarmed one.
    fn is_unarmed(&mut self, ped: GameRef, w: u32) -> bool {
        w == 0 || w == UNARMED || w == self.unarmed(ped)
    }

    /// The scripts' way of putting both story characters' weapons away: the unarmed weapon held
    /// at once, then _HIDE_PED_WEAPONS(ped, 2, 1).
    fn put_away(&mut self, ped: GameRef, unarmed: u32) {
        self.n.call("SET_CURRENT_PED_WEAPON", &hold_args(ped, unarmed));
        if self.n.call_hash(HIDE_PED_WEAPONS, &holster_args(ped)).is_none() && !self.hide_missing_told {
            self.hide_missing_told = true;
            ffi::log("vimp: weapons: _HIDE_PED_WEAPONS is not in this build: copies put away with SET_CURRENT_PED_WEAPON(unarmed) only");
        }
    }

    /// A draw for `ped` to be read back (and logged) a moment from now; the copy's earlier one
    /// is dropped.
    fn check_hand(&mut self, ped: GameRef, wanted: u32) {
        self.weapon_checks.retain(|c| c.0 != ped);
        if self.weapon_checks.len() < 64 {
            self.weapon_checks.push((ped, wanted, Instant::now() + WEAPON_CHECK_AFTER));
        }
    }

    /// GET_CURRENT_PED_WEAPON(ped, &hash, point, 1): the weapon at one attach point (0 the hand),
    /// as the scripts read the protagonists' hand and body before a scene. None: no such native.
    fn weapon_at(&mut self, ped: GameRef, point: u64) -> Option<u32> {
        let mut out = [0u64; 4];
        let p = out.as_mut_ptr() as u64;
        self.n.call("GET_CURRENT_PED_WEAPON", &[ped[0], ped[1], p, point, 1])?;
        Some(out[0] as u32)
    }

    /// Copies' hands read back a moment after they were to draw or put a weapon away: logged, so a
    /// play log shows whether the gun really went in or out of the hand.
    fn pump_weapon_checks(&mut self) {
        if self.weapon_checks.is_empty() && self.body_checks.is_empty() {
            return;
        }
        let now = Instant::now();
        let bodies: Vec<GameRef> = self.body_checks.iter().filter(|c| now >= c.1).map(|c| c.0).collect();
        self.body_checks.retain(|c| now < c.1);
        for ped in bodies {
            self.read_body(ped);
        }
        let due: Vec<(GameRef, u32)> = self.weapon_checks.iter().filter(|c| now >= c.2).map(|c| (c.0, c.1)).collect();
        self.weapon_checks.retain(|c| now < c.2);
        for (ped, wanted) in due {
            if !self.flag("DOES_ENTITY_EXIST", ped) || self.weapon_check_logs >= WEAPON_CHECK_LOGS {
                continue;
            }
            self.weapon_check_logs += 1;
            let hand = self.weapon_at(ped, 0);
            let holstered = self.n.call_hash(IS_WEAPON_HOLSTERED, &[ped[0], ped[1]]).map(|r| r[0] & 0xFF != 0);
            let armed = hand.is_some_and(|h| !self.is_unarmed(ped, h));
            let verdict = match (wanted, hand) {
                (_, None) => "hand unreadable",
                (0, Some(_)) if armed => "a gun is STILL in its hand",
                (0, Some(_)) => "hand empty, as wanted",
                (w, Some(h)) if h == w => "the gun is in its hand, as wanted",
                (_, Some(_)) => "NOT the wanted gun in its hand",
            };
            let giving = wanted != 0 && self.giving.iter().any(|g| g.0 == ped && g.1 == wanted);
            ffi::log(&format!(
                "vimp: weapons: a player's copy {:.1} s after it was to {}: hand {}, holstered {}: {verdict}{}",
                WEAPON_CHECK_AFTER.as_secs_f32(),
                if wanted == 0 { "put its weapon away".to_string() } else { format!("draw {wanted:#010x}") },
                hand.map_or("?".to_string(), |h| format!("{h:#010x}")),
                match holstered {
                    Some(true) => "yes",
                    Some(false) => "no",
                    None => "?",
                },
                if giving { " (its give is still running)" } else { "" },
            ));
        }
    }

    /// A copy's loadout has ended: its body attach points are shown now (`body_weapons`), and
    /// what sits at the hand and the body points is read back a moment later ([`Self::read_body`]).
    fn show_body_weapons(&mut self, ped: GameRef) {
        if !self.flag("DOES_ENTITY_EXIST", ped) {
            return;
        }
        if self.body_weapons {
            let made = BODY_POINTS.iter().filter(|&&p| self.n.call_hash(ATTACH_POINT_VISIBILITY, &attach_visible_args(ped, p)).is_some()).count();
            ffi::log(&format!(
                "vimp: loadout: a player's copy's body attach points shown: {made} of {} calls made{}",
                BODY_POINTS.len(),
                if made == 0 { " (_SET_PED_WEAPON_ATTACH_POINT_VISIBILITY is not in this build)" } else { "" }
            ));
        }
        self.body_checks.retain(|c| c.0 != ped);
        if self.body_checks.len() < 64 {
            self.body_checks.push((ped, Instant::now() + WEAPON_CHECK_AFTER));
        }
    }

    /// The weapon at the hand and at each body attach point of a copy, logged.
    fn read_body(&mut self, ped: GameRef) {
        if !self.flag("DOES_ENTITY_EXIST", ped) {
            return;
        }
        let at: Vec<String> = READ_POINTS
            .iter()
            .map(|&p| match self.weapon_at(ped, p) {
                Some(w) if self.is_unarmed(ped, w) => format!("{p}: none"),
                Some(w) => format!("{p}: {w:#010x}"),
                None => format!("{p}: ?"),
            })
            .collect();
        ffi::log(&format!(
            "vimp: loadout: a player's copy's weapons by attach point (0 the hand; 2, 3, 9, 10 the body) {:.1} s after its loadout: {}{}",
            WEAPON_CHECK_AFTER.as_secs_f32(),
            at.join(", "),
            if self.body_weapons { "" } else { " (body_weapons = 0)" }
        ));
    }

    /// One give of a copy's loadout ended; the loadout's line is logged when the last one has.
    fn stow_ended(&mut self, ped: GameRef, weapon: u32, ok: bool) {
        let Some(s) = self.stowing.get_mut(&ped) else { return };
        if !s.left.remove(&weapon) {
            return;
        }
        if !ok {
            s.failed.push(weapon);
        }
        if s.left.is_empty()
            && let Some(s) = self.stowing.remove(&ped)
        {
            let failed: Vec<String> = s.failed.iter().map(|w| format!("{w:#010x}")).collect();
            ffi::log(&format!(
                "vimp: loadout: a player's copy was given {} of {} weapons{}",
                s.asked - s.failed.len(),
                s.asked,
                if failed.is_empty() { String::new() } else { format!(" (failed: {})", failed.join(", ")) }
            ));
            self.show_body_weapons(ped);
        }
    }

    /// Larp's give wrapper (VI_GIVE_ITEM_TO_PED_ASYNC, the one VI Menu gives weapons with): the
    /// ped (2 cells), the 48-byte give request (weapon at +0x10, 1 at +0x18, ammo at +0x1C, reason
    /// 0xE4DF46D5 at +0x24, equip at +0x28: only the weapon the copy is to hold), token 0, the
    /// task type.
    fn give_weapon(&mut self, ped: GameRef, weapon: u32) -> Give {
        if self.given.contains(&(ped, weapon)) {
            return Give::Had;
        }
        if self.give_off {
            return Give::Off;
        }
        let equip = self.held.get(&ped) == Some(&weapon);
        match crate::look::task_call(GIVE_WRAPPER, &give_args(ped, weapon, equip)) {
            Ok((task, pin)) => {
                if self.given.len() > 1024 {
                    self.given.clear();
                }
                self.given.insert((ped, weapon));
                self.giving.push((ped, weapon, task, pin, Instant::now()));
                ffi::log(&format!("vimp: weapons: giving {weapon:#010x} to a player's ped{}", if equip { "" } else { " (stowed)" }));
                Give::Started
            }
            Err(rc) => {
                if matches!(rc, -2 | -3 | -100) {
                    self.give_off = true;
                    ffi::log(&format!("vimp: weapons: larp has no give wrapper (status {rc}); replicas hold no guns (a larp from 2026-12-07 or later has it)"));
                    Give::Off
                } else {
                    if !self.give_retry.iter().any(|r| r.0 == ped && r.1 == weapon) {
                        if rc != ffi::SCRIPT_NOT_READY {
                            ffi::log(&format!("vimp: weapons: giving {weapon:#x} to a player's ped failed (status {rc}); trying again"));
                        }
                        self.give_retry.push((ped, weapon, 0));
                    }
                    Give::Later
                }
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
                    if s.kind == EntityKind::Vehicle {
                        self.fresh_cars.push((r, Instant::now()));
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
        // A new vehicle waits while the title's table of unfinished new vehicles is filling (see
        // `pending`); it does not count as a refusal.
        if s.kind == EntityKind::Vehicle
            && let Some(p) = pending::vehicles()
        {
            self.pending_max = self.pending_max.max(p.ids.len() as u32);
            if !p.room() {
                if !self.pending_waiting {
                    self.pending_waiting = true;
                    ffi::log(&format!("vimp: {} new vehicles are still unfinished in the game's table (of {}): vimp's next car waits", p.ids.len(), p.capacity));
                }
                return Job::Retry { at: Instant::now() + std::time::Duration::from_millis(500), tries: s.tries };
            }
            self.pending_waiting = false;
        }
        match self.request(s) {
            Ok((task, pin)) => match Self::task_result(task) {
                Ok(Some(r)) => {
                    Self::unpin(pin);
                    if s.kind == EntityKind::Vehicle {
                        self.fresh_cars.push((r, Instant::now()));
                    }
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

    /// Copies' gadget props: made ones attached, late ones deleted, gone copies' removed.
    fn pump_gadgets(&mut self) {
        if self.gadgets.len() == 0 && !self.gadget_props {
            return;
        }
        self.with_gadgets(|p, g| p.pump(g, Instant::now()));
    }

    /// The gadget props taken out while they call back into the game (a removal deletes through
    /// [`Game::delete`], which looks for a prop of its own: none while taken).
    fn with_gadgets<R>(&mut self, f: impl FnOnce(&mut gadget::GadgetProps, &mut Self) -> R) -> R {
        let mut p = std::mem::take(&mut self.gadgets);
        let r = f(&mut p, self);
        self.gadgets = p;
        r
    }

    /// Lets go of every request (vimp unloading).
    pub fn cancel_spawns(&mut self) {
        self.with_gadgets(|p, g| p.clear(g));
        self.dresser.cancel(&mut LookCtx(&mut self.n, false));
        self.bags.clear();
        for s in self.spawns.drain(..) {
            if let Job::Running { pin, .. } = s.job {
                Self::unpin(pin);
            }
        }
    }

    pub fn uptime_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// The weapon `ped` is to hold, remembered (a give ending for it puts it in the hand).
    fn remember_held(&mut self, ped: GameRef, w: u32) {
        if self.held.len() > 256 {
            self.held.clear();
        }
        self.held.insert(ped, w);
    }

    /// A gadget the copy could not be given, while it is still what the copy is to hold
    /// (`gadget_props`): its guns are put away and the gadget is shown as a prop in its right
    /// hand (`gadget`).
    fn gadget_fallback(&mut self, ped: GameRef, weapon: u32, why: &str) {
        if !self.gadget_props || !gadget::is_gadget(weapon) || self.held.get(&ped) != Some(&weapon) {
            return;
        }
        self.with_gadgets(|p, g| p.set(g, ped, weapon));
        let unarmed = self.unarmed(ped);
        self.held.insert(ped, unarmed);
        self.put_away(ped, unarmed);
        if self.hidden.len() > 256 {
            self.hidden.clear();
        }
        if self.weapon_hide && self.hidden.insert(ped) {
            self.n.call("SET_PED_CURRENT_WEAPON_VISIBLE", &weapon_visible_args(ped, false));
        }
        self.check_hand(ped, 0);
        ffi::log(&format!("vimp: weapons: a player's copy holds gadget {weapon:#010x} as a prop ({why}): its guns put away (gadget_props = 1)"));
    }
}

/// The gadget props through vimp's spawn queue and the hand-prop natives (layouts: `gadget`).
impl gadget::PropGame for LarpGame {
    fn exists(&mut self, e: GameRef) -> bool {
        e != [0, 0] && self.flag("DOES_ENTITY_EXIST", e)
    }

    fn valid(&mut self, model: u64) -> Option<bool> {
        self.n.call("IS_MODEL_VALID", &[model]).map(|r| r[0] & 0xFF != 0)
    }

    /// An object at the copy (the attach moves it to the hand).
    fn make(&mut self, model: u64, at: GameRef) -> Ticket {
        let pos = self.coords(at).unwrap_or([0.0; 3]);
        Game::spawn(self, EntityKind::Object, model, pos, 0.0)
    }

    /// Kept by the script that made it (SET_ENTITY_AS_MISSION_ENTITY), and known as vimp's own,
    /// so `share_props` leaves it out.
    fn made(&mut self, t: Ticket) -> Option<Result<GameRef, String>> {
        match self.finished.remove(&t) {
            Some(SpawnStatus::Done(r)) => {
                self.kinds.insert(r, EntityKind::Object);
                self.n.call("SET_ENTITY_AS_MISSION_ENTITY", &[r[0], r[1], 1, 1]);
                Some(Ok(r))
            }
            Some(SpawnStatus::Failed(why)) => Some(Err(why)),
            Some(SpawnStatus::Pending) => None,
            None if self.spawns.iter().any(|s| s.ticket == t) => None,
            None => Some(Err("unknown request".into())),
        }
    }

    /// SET_ENTITY_COLLISION(obj, 0, 0, 0), GET_PED_BONE_INDEX(ped, tag) for PH_R_Hand (else
    /// SKEL_R_Hand), then ATTACH_ENTITY_TO_ENTITY (14 cells) and IS_ENTITY_ATTACHED read back.
    fn attach(&mut self, obj: GameRef, ped: GameRef, weapon: u32) -> Result<i64, String> {
        self.n.call("SET_ENTITY_COLLISION", &gadget::collision_off_args(obj));
        let mut bone = -1i64;
        for tag in [gadget::PH_R_HAND, gadget::SKEL_R_HAND] {
            let Some(r) = self.n.call("GET_PED_BONE_INDEX", &[ped[0], ped[1], tag]) else {
                return Err("GET_PED_BONE_INDEX is not in this build".into());
            };
            bone = i64::from(r[0] as u32 as i32);
            if bone >= 0 {
                if tag != gadget::PH_R_HAND {
                    ffi::log("vimp: gadget: the copy has no PH_R_Hand bone: attached at SKEL_R_Hand");
                }
                break;
            }
        }
        if bone < 0 {
            return Err("the copy has no right hand bone".into());
        }
        let rot = gadget::rot_for(weapon);
        ffi::log(&format!("vimp: gadget: attaching turned {:?} (x y z degrees)", rot));
        if self.n.call("ATTACH_ENTITY_TO_ENTITY", &gadget::attach_args_rot(obj, ped, bone as u64, rot)).is_none() {
            return Err("ATTACH_ENTITY_TO_ENTITY is not in this build".into());
        }
        if !self.flag("IS_ENTITY_ATTACHED", obj) {
            ffi::log("vimp: gadget: IS_ENTITY_ATTACHED reads no for the prop just attached");
        }
        Ok(bone)
    }

    fn remove(&mut self, obj: GameRef) {
        if self.flag("DOES_ENTITY_EXIST", obj) {
            Game::delete(self, obj);
        } else {
            self.kinds.remove(&obj);
        }
    }

    fn log(&mut self, line: &str) {
        ffi::log(line);
    }
}

impl Game for LarpGame {
    fn local_player(&mut self) -> Option<LocalPlayer> {
        // Once a frame: car look changes made two seconds ago are read back (logged).
        self.car_looks.tick(&mut self.n, Instant::now());
        self.fits.tick(&mut self.n, &mut carlook::fitted, Instant::now());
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
        // Climbing and vaulting both play as a climb on copies (ReVIved-MP's A102 reads both).
        if self.flag("IS_PED_CLIMBING", ped) || self.flag("IS_PED_VAULTING", ped) {
            fl |= flags::CLIMBING;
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
            item_state: if self.combat { self.gadget_local.now.item_state } else { 0 },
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
        // A copy removed takes its gadget prop along.
        self.with_gadgets(|p, g| p.drop_ped(g, entity, "the copy is removed"));
        self.gadget_copies.remove(&entity);
        self.aims.remove(&entity);
        self.fired.remove(&entity);
        self.task_part.remove(&entity);
        // A vehicle deleted while in the title's table of unfinished vehicles would stay listed.
        if self.kinds.get(&entity) == Some(&EntityKind::Vehicle) {
            self.fresh_cars.retain(|c| c.0 != entity);
            if pending::check(entity, true) == Some(true) {
                self.pending_drops += 1;
                ffi::log("vimp: a car vimp deletes was still in the game's table of unfinished vehicles; taken off first");
            }
        }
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
        let z0 = self.entity_pos(ped).map(|p| p[2]);
        let r = self.n.call("TASK_JUMP", &[ped[0], ped[1], 0]);
        ffi::log(&format!("vimp: a player's copy jumps (TASK_JUMP {})", if r.is_some() { "called" } else { "refused" }));
        if let Some(z0) = z0 {
            self.jumps.push((ped, Instant::now(), z0, 0));
        }
    }

    /// Down: SET_PED_CAN_RAGDOLL(ped, 1) (a copy is made with ragdoll off), then
    /// TASK_KNOCKED_OUT(ped, -1, 1): down until told otherwise (the duration in ms, -1 open,
    /// as the title's scripts pass it). Up: _TASK_KNOCKED_OUT_SET_DURATION(ped, 0), then
    /// CLEAR_PED_TASKS(ped, 1, 0) and ragdoll off again.
    fn ped_down(&mut self, ped: GameRef, down: bool) {
        // A far (simplified) ped has no task part, which TASK_KNOCKED_OUT reads unchecked.
        if pedguard::has(ped, &pedguard::TASKS) == Some(false) {
            return;
        }
        if down {
            self.n.call("SET_PED_CAN_RAGDOLL", &[ped[0], ped[1], 1]);
            self.n.call("TASK_KNOCKED_OUT", &[ped[0], ped[1], (-1i64) as u64, 1]);
        } else {
            self.n.call("_TASK_KNOCKED_OUT_SET_DURATION", &[ped[0], ped[1], 0]);
            self.n.call("CLEAR_PED_TASKS", &[ped[0], ped[1], 1, 0]);
            self.n.call("SET_PED_CAN_RAGDOLL", &[ped[0], ped[1], 0]);
        }
    }

    /// Crouch: TASK_DUCK(ped, ms) for a little longer than the client re-issues it while the copy
    /// stands (a walk task replaces it, and it ends by itself when no longer asked for); stand:
    /// CLEAR_PED_TASKS (the walk tasks take over again).
    fn ped_crouch(&mut self, ped: GameRef, on: bool) {
        if on {
            self.n.call("TASK_DUCK", &[ped[0], ped[1], u64::from(vimp_client::motion::DUCK_MS)]);
        } else {
            self.n.call("CLEAR_PED_TASKS", &[ped[0], ped[1], 1, 0]);
        }
    }

    /// TASK_CLIMB(ped, 0): the game's climb-or-vault, as for a jump (3 cells).
    fn ped_climb(&mut self, ped: GameRef) {
        self.n.call("TASK_CLIMB", &[ped[0], ped[1], 0]);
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

    /// IS_ENTITY_IN_AIR(e) and GET_ENTITY_HEIGHT_ABOVE_GROUND(e): the game's scripts.
    fn in_air(&mut self, entity: GameRef) -> Option<(bool, f32)> {
        let up = self.n.call("IS_ENTITY_IN_AIR", &[entity[0], entity[1]])?[0] & 0xFF != 0;
        let h = self.n.call("GET_ENTITY_HEIGHT_ABOVE_GROUND", &[entity[0], entity[1]]).map(|r| c2f(r[0]))?;
        h.is_finite().then_some((up, h))
    }

    /// SET_ENTITY_HAS_GRAVITY(e, on): the game's scripts.
    fn set_gravity(&mut self, entity: GameRef, on: bool) {
        self.n.call("SET_ENTITY_HAS_GRAVITY", &[entity[0], entity[1], u64::from(on)]);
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
            // Not on a ped without the part the command reads unchecked (see `pedguard`).
            None if pedguard::has(ped, &pedguard::CLEAR_TASKS) == Some(false) => {}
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
        // Down: a living ped of ours ragdolling (IS_PED_RAGDOLL, as the title's scripts call it),
        // asked only of a ped with its task part (a far, simplified ped lacks parts such reads use).
        let down = self.npc_down
            && !dead
            && self.kinds.get(&entity) != Some(&EntityKind::Vehicle)
            && self.flag("IS_ENTITY_A_PED", entity)
            && pedguard::has(entity, &pedguard::TASKS) == Some(true)
            && self.flag("IS_PED_RAGDOLL", entity);
        let flags = if dead { entity_flags::DEAD } else if down { entity_flags::DOWN } else { 0 };
        Some(EntityState { time_ms: self.uptime_ms() as u32, pos, rot, vel, health, flags, ..Default::default() })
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
        // A far (simplified) ped without a health part takes the game down here (see `pedguard`):
        // left as it is (a player's copy is put right on a later pass; a hit on such an NPC is lost).
        if self.health_guard && pedguard::has(entity, &pedguard::HEALTH) == Some(false) {
            self.no_health_part += 1;
            if self.no_health_part.is_power_of_two() {
                ffi::log(&format!("vimp: a far ped has no health part: not set ({} so far)", self.no_health_part));
            }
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
        // A simplified ped (far off) lacks the part the command reads unchecked (see `pedguard`);
        // victim and attacker both, when peds.
        if pedguard::has(victim, &pedguard::DAMAGE) == Some(false) || pedguard::has(attacker, &pedguard::DAMAGE) == Some(false) {
            return false;
        }
        self.n.call("HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY", &[victim[0], victim[1], attacker[0], attacker[1], 1, 1]).is_some_and(|r| r[0] & 0xFF != 0)
    }

    /// CLEAR_ENTITY_LAST_DAMAGE_ENTITY(e): the game's scripts.
    fn clear_damage(&mut self, victim: GameRef) {
        self.n.call("CLEAR_ENTITY_LAST_DAMAGE_ENTITY", &[victim[0], victim[1]]);
    }

    /// Peds: APPLY_DAMAGE_TO_PED(ped, damage, bone -1, source ped, 1, weapon):
    /// the game's scripts (1000, -1, source, 1, 0x4C9EF866). Others: their health
    /// less the damage (SET_ENTITY_HEALTH, above).
    ///
    /// A ped not ours to play (an NPC we own) hit by another player's weapon takes it as a
    /// bullet from one metre off on the shooter's side, owned by the shooter's copy (ReVIved-MP's
    /// A119; see `hitcheck`), so it reacts as to a shot. Either way the ped is looked at
    /// [`hitcheck::CHECK_AFTER`] later and set by hand if the damage did not take.
    fn apply_damage(&mut self, entity: GameRef, kind: EntityKind, amount: i32, attacker: GameRef, weapon: u32) {
        let amount = amount.max(0);
        if kind == EntityKind::Ped && self.health_guard && pedguard::has(entity, &pedguard::HEALTH) == Some(false) {
            // As in `set_health`: nothing to take the damage yet.
            return;
        }
        if kind == EntityKind::Ped {
            let before = self.health(entity).filter(|h| *h > 0);
            let mine = self.ped() == Some(entity);
            let at = self.entity_pos(entity);
            let by = (attacker != [0, 0]).then(|| self.entity_pos(attacker)).flatten();
            let bullet = !mine && weapon != 0 && self.n.get("SHOOT_SINGLE_BULLET_BETWEEN_COORDS").is_some();
            let mut done = false;
            if let (true, Some(at), Some(by)) = (bullet, at, by) {
                let (from, to) = hitcheck::bullet(at, by);
                self.n.call(
                    "SHOOT_SINGLE_BULLET_BETWEEN_COORDS",
                    &[pack_xy(from[0], from[1]), f2c(from[2]), pack_xy(to[0], to[1]), f2c(to[2]), amount as u64, 1, u64::from(weapon), attacker[0], attacker[1], 1, f2c(-1.0), 0],
                );
                done = true;
            } else if self.n.get("APPLY_DAMAGE_TO_PED").is_some() {
                let w = if weapon == 0 { 0x4C9E_F866 } else { weapon };
                self.n.call("APPLY_DAMAGE_TO_PED", &[entity[0], entity[1], amount as u64, (-1i64) as u64, attacker[0], attacker[1], 1, u64::from(w)]);
                done = true;
            }
            if let Some(h) = before {
                if !done || !self.hits.add(entity, h, amount, attacker, Instant::now()) {
                    // Nothing to fire it with, or too many waiting: set now.
                    self.set_health(entity, h - amount, attacker);
                }
            }
            return;
        }
        if let Some(h) = self.health(entity) {
            self.set_health(entity, h - amount, attacker);
        }
    }

    /// Drawn as the game's scripts put a weapon in the story partner's hand
    /// ([`hold_args`]). A replica ped that does not own the weapon may refuse it
    /// (GIVE_WEAPON_TO_PED is not in this build's name table), so it is given first and held once
    /// the give is done (pump_gives). 0 (its player put the weapon away): put away as the scripts
    /// put the story characters' weapons away ([`Self::put_away`]); SET_CURRENT_PED_WEAPON(unarmed)
    /// alone left the gun in a copy's hand (2026-12-09). The hand is read back and logged a moment
    /// later (pump_weapon_checks).
    ///
    /// A gadget (rod, binoculars, flashlight) is given and drawn like a gun ([`give_ammo`] asks it
    /// without ammo), so the copy holds it with the game's grip and hold animations. Should that
    /// fail (`gadget_props`), it is shown as a prop instead ([`Self::gadget_fallback`]); a gadget
    /// the game refused, or any gadget when larp cannot give, goes straight to the prop. Any
    /// draw removes the copy's earlier prop.
    fn ped_weapon(&mut self, ped: GameRef, weapon: u32) {
        let is_gadget = gadget::is_gadget(weapon);
        if is_gadget && self.gadget_props && (self.give_off || self.gadget_refused.contains(&weapon)) {
            self.remember_held(ped, weapon);
            let why = if self.give_off { "larp cannot give" } else { "the game refused it before" };
            self.gadget_fallback(ped, weapon, why);
            return;
        }
        self.with_gadgets(|p, g| p.drop_ped(g, ped, "its player holds something else"));
        let put_away = self.is_unarmed(ped, weapon);
        let w = if put_away { self.unarmed(ped) } else { weapon };
        self.remember_held(ped, w);
        if put_away {
            self.put_away(ped, w);
            if self.hidden.len() > 256 {
                self.hidden.clear();
            }
            if self.weapon_hide && self.hidden.insert(ped) {
                self.n.call("SET_PED_CURRENT_WEAPON_VISIBLE", &weapon_visible_args(ped, false));
            }
        } else {
            if self.hidden.remove(&ped) {
                self.n.call("SET_PED_CURRENT_WEAPON_VISIBLE", &weapon_visible_args(ped, true));
            }
            match self.give_weapon(ped, w) {
                Give::Had => {
                    self.n.call("SET_CURRENT_PED_WEAPON", &hold_args(ped, w));
                }
                Give::Off if is_gadget && self.gadget_props => {
                    self.check_hand(ped, w);
                    self.gadget_fallback(ped, w, "larp cannot give");
                    return;
                }
                _ => {}
            }
        }
        self.check_hand(ped, if put_away { 0 } else { w });
        ffi::log(&format!(
            "vimp: weapons: a player's copy {} {w:#010x}{}{}",
            if put_away { "puts its weapon away (holster), unarmed" } else { "draws" },
            if put_away && self.weapon_hide { " (and hides the hand's weapon: weapon_hide = 1)" } else { "" },
            if is_gadget { " (a gadget, given for real with no ammo; a prop should the give fail)" } else { "" }
        ));
    }

    /// A copy's gadget use (see `gadget_use`): kept per copy and applied by `pump_gadget_use`
    /// (the flashlight's object exists only once the give and draw are done).
    fn ped_gadget(&mut self, ped: GameRef, weapon: u32, light: bool, item_state: u32) {
        let now = Instant::now();
        let quiet = !gadget::is_gadget(weapon) && item_state == 0;
        match self.gadget_copies.get_mut(&ped) {
            Some(c) => {
                let was = (c.weapon, c.light, c.item_state);
                c.want(weapon, light, item_state, now);
                if was != (weapon, light, item_state) && !(quiet && !gadget::is_gadget(was.0) && was.2 == 0) {
                    ffi::log(&format!("{} (received)", gadget_use::describe("a player's copy", weapon, gadget_use::Use { raised: false, light, item_state }, 0)));
                }
            }
            None if quiet => return,
            None => {
                if self.gadget_copies.len() > 256 {
                    self.gadget_copies.clear();
                }
                self.gadget_copies.insert(ped, gadget_use::Copy::new(weapon, light, item_state, now));
                ffi::log(&format!("{} (received)", gadget_use::describe("a player's copy", weapon, gadget_use::Use { raised: false, light, item_state }, 0)));
            }
        }
        self.pump_gadget_use();
    }

    /// The pointing gesture ([`point_clip`]), upper body only, the arm turned to `at` by IK
    /// every frame while it points.
    fn ped_point(&mut self, ped: GameRef, at: Option<[f32; 3]>) {
        let Some(at) = at else {
            if let Some(p) = self.pointing.remove(&ped)
                && p.started
            {
                self.stop_point(ped, p.dict, p.clip);
            }
            return;
        };
        if let Some(p) = self.pointing.get_mut(&ped) {
            p.at = at;
            if p.started {
                self.aim_arm(ped, at);
            }
            return;
        }
        let model = self.model(ped);
        let male = self.n.call("IS_PED_MALE", &[ped[0], ped[1]]).is_none_or(|r| r[0] & 0xFF != 0);
        let (d, c) = point_clip(model, male);
        let (dict, clip) = (vimp_proto::model::joaat(d), vimp_proto::model::joaat(c));
        self.n.call("REQUEST_ANIM_DICT", &[u64::from(dict)]);
        let long_ago = Instant::now().checked_sub(POINT_CHECK).unwrap_or_else(Instant::now);
        self.pointing.insert(ped, Point { dict, clip, started: false, since: Instant::now(), checked: long_ago, at });
        self.pump_points();
    }

    fn point_target(&mut self) -> Option<[f32; 3]> {
        let ped = self.ped()?;
        let heading = self.heading(ped);
        self.camera_ray(heading, POINT_RANGE)
    }

    fn other_menu_open(&mut self) -> bool {
        let f = *self.vimenu_open.get_or_insert_with(ffi::vimenu_menu_open);
        // SAFETY: VI Menu's export, no arguments.
        f.is_some_and(|f| unsafe { f() } != 0)
    }

    fn carried_weapons(&mut self, ped: GameRef) -> Option<Vec<u32>> {
        if !self.flag("DOES_ENTITY_EXIST", ped) {
            return None;
        }
        let mut v = Vec::new();
        for w in crate::weapons::ALL {
            match self.has_weapon(ped, w) {
                Some(true) => v.push(w),
                Some(false) => {}
                None => return None,
            }
        }
        Some(v)
    }

    fn stow_weapons(&mut self, ped: GameRef, weapons: &[u32]) -> vimp_client::loadout::Stowed {
        let mut out = vimp_client::loadout::Stowed::default();
        let mut left = std::collections::HashSet::new();
        for &w in weapons {
            if w == 0 || w == UNARMED {
                continue;
            }
            if self.given.contains(&(ped, w)) {
                out.had += 1;
            } else if self.give_off {
                out.failed += 1;
            } else if left.insert(w) {
                self.stow_queue.push_back((ped, w));
                out.given += 1;
            }
        }
        if !left.is_empty() {
            let asked = left.len();
            self.stowing.insert(ped, Stowing { left, asked, failed: Vec::new() });
        } else if out.had > 0 {
            // Nothing to give (it has them all): the body is shown and read back all the same.
            self.show_body_weapons(ped);
        }
        out
    }

    /// A copy's shot: from the muzzle of the weapon in its hand (`copy_bullet`), damage 0 (the
    /// hit is the shooter's to report). With `fire_task`, an aiming copy fires its own weapon
    /// with the weapon task instead (one single shot), and vimp's bullet is left out.
    fn fire_shot(&mut self, shooter: GameRef, from: [f32; 3], to: [f32; 3], weapon: u32) {
        if self.fire_task && shooter != [0, 0] && self.aims.contains_key(&shooter) && self.task_parts(shooter).may_give() {
            if self.weapon_task(shooter, shoot::MODE_FIRE, to, shoot::FIRE_MS, shoot::SINGLE_SHOT) {
                if self.fired.is_empty() {
                    ffi::log("vimp: a player's copy fires its own weapon with the weapon task (fire_task)");
                }
                self.fired.insert(shooter, Instant::now());
                return;
            }
        }
        self.copy_bullet(shooter, from, to, weapon, 0);
    }

    /// As [`Self::fire_shot`]'s bullet, with `damage` in it (the game's own calls pass 1 to 100).
    fn fire_bullet(&mut self, shooter: GameRef, from: [f32; 3], to: [f32; 3], weapon: u32, damage: i32) {
        self.copy_bullet(shooter, from, to, weapon, damage);
    }

    /// Turned to its aim, and with `aim_task` (default) raising what it holds at it: the weapon
    /// task in aim mode, held (-1) until aiming ends (see `shoot`); given again when the aim
    /// turns or now and then (`shoot::retask_due`), never during a fire task. Without it,
    /// `aim_pose` gives the go-to-while-aiming task as before: 13 cells, ped (2), goal (xy, z),
    /// aim (xy, z), move ratio 0, stop radius 0.5, then 0s (no firing), the goal 4 m along the aim.
    /// Aiming over, CLEAR_PED_TASKS.
    fn ped_aim(&mut self, ped: GameRef, at: Option<[f32; 3]>, heading: f32) {
        let Some(at) = at else {
            if self.aims.remove(&ped).is_some() && pedguard::has(ped, &pedguard::CLEAR_TASKS) != Some(false) {
                self.n.call("CLEAR_PED_TASKS", &[ped[0], ped[1], 1, 0]);
            }
            return;
        };
        self.set_heading(ped, heading);
        if !self.aim_task && !self.aim_pose {
            return;
        }
        if self.fired.get(&ped).is_some_and(|t| t.elapsed() < shoot::FIRE_HOLD) {
            return;
        }
        let Some(pos) = self.entity_pos(ped) else { return };
        let due = self.aims.get(&ped).is_none_or(|(was, t)| shoot::retask_due(*was, at, pos, t.elapsed()));
        if !due {
            return;
        }
        if !self.task_parts(ped).may_give() {
            // Kept as asked (not given): asked again only as due.
            self.aims.insert(ped, (at, Instant::now()));
            return;
        }
        let given = if self.aim_task {
            let ok = self.weapon_task(ped, shoot::MODE_AIM, at, -1, 0);
            if ok && !self.aim_task_told {
                self.aim_task_told = true;
                ffi::log("vimp: a player's copy aims with the weapon task (aim_task)");
            }
            ok
        } else {
            let d = [at[0] - pos[0], at[1] - pos[1]];
            let len = d[0].hypot(d[1]).max(0.01);
            let goal = [pos[0] + d[0] / len * 4.0, pos[1] + d[1] / len * 4.0, pos[2]];
            let mut a = [0u64; 13];
            a[0] = ped[0];
            a[1] = ped[1];
            a[2] = pack_xy(goal[0], goal[1]);
            a[3] = f2c(goal[2]);
            a[4] = pack_xy(at[0], at[1]);
            a[5] = f2c(at[2]);
            a[6] = f2c(0.0);
            a[7] = f2c(0.5);
            let ok = self.n.call("TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD", &a).is_some();
            if ok && self.aims.is_empty() {
                ffi::log("vimp: a player's copy takes the aiming stance (aim_pose)");
            }
            ok
        };
        // Kept even when not given (the task missing from this build): asked again only as due.
        let _ = given;
        self.aims.insert(ped, (at, Instant::now()));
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
        // Each listed object keeps a script reference until it is gone, from a fixed pool the
        // title traps on when it runs dry (see `pending`): no object listing while it is filling.
        if kind == EntityKind::Object
            && let Some(u) = pending::ref_pool_use()
            && u > pending::REF_POOL_MAX_USE
        {
            if !self.refs_told {
                self.refs_told = true;
                ffi::log(&format!("vimp: share_props: the game's script references are {:.0}% used; objects are not listed until that drops", u * 100.0));
            }
            return None;
        }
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

    /// GET_VEHICLE_PED_IS_ENTERING(ped, 0) and GET_SEAT_PED_IS_TRYING_TO_ENTER(ped), called as
    /// ReVIved-MP's jack guard calls them on this build (not yet seen here: `jack_guard = 0` turns
    /// it off). Asked only of the local player, four times a second.
    fn entering(&mut self, ped: GameRef) -> Option<(GameRef, i8)> {
        if !self.jack_guard {
            return None;
        }
        let r = self.n.call("GET_VEHICLE_PED_IS_ENTERING", &[ped[0], ped[1], 0])?;
        let v = [r[0], r[1]];
        if v == [0, 0] {
            return None;
        }
        let seat = self.n.call("GET_SEAT_PED_IS_TRYING_TO_ENTER", &[ped[0], ped[1]])?[0] as u32 as i32;
        (-1..=15).contains(&seat).then_some((v, seat as i8))
    }

    /// GET_PED_IN_VEHICLE_SEAT(v, seat).
    fn seat_occupant(&mut self, vehicle: GameRef, seat: i8) -> Option<GameRef> {
        let r = self.n.call("GET_PED_IN_VEHICLE_SEAT", &[vehicle[0], vehicle[1], i64::from(seat) as u64])?;
        let p = [r[0], r[1]];
        (p != [0, 0]).then_some(p)
    }

    /// TASK_FLEE_PED(ped, from (2 cells), 0, 0) on the game's own peds on foot near `at`, found
    /// by `closest_ambient` (no copies, no players) at the shot and at 8 points on rings of 10 and
    /// 20 m (nine GET_CLOSEST_PED calls, never a listing of every ped), up to 12 a shot and each at most
    /// once in 15 s, with the task part checked first. ReVIved-MP (A116) found this build's people
    /// don't react to a scripted shot, and calls the task so (its handler at RVA 0x44C5260 takes a
    /// value and a flag word, both 0). Not yet seen in vimp: `npc_scare = 0` turns it off.
    fn scare_peds(&mut self, from: GameRef, at: [f32; 3], radius: f32) -> usize {
        if !self.npc_scare {
            return 0;
        }
        let ring = |r: f32, i: usize| {
            let a = i as f32 * std::f32::consts::FRAC_PI_4;
            [at[0] + r * a.cos(), at[1] + r * a.sin(), at[2]]
        };
        let r1 = radius / 3.0;
        let points: Vec<([f32; 3], f32)> = std::iter::once((at, r1))
            .chain((0..4).map(|i| (ring(r1, 2 * i), r1)))
            .chain((0..4).map(|i| (ring(2.0 * r1, 2 * i + 1), r1)))
            .collect();
        let mut peds: Vec<GameRef> = Vec::new();
        for (p, r) in points {
            if let Some(e) = self.closest_ambient(EntityKind::Ped, p, r)
                && !peds.contains(&e)
            {
                peds.push(e);
            }
        }
        self.scared.retain(|_, t| t.elapsed() < Duration::from_secs(60));
        let mut n = 0;
        for p in peds {
            if n >= 12 {
                break;
            }
            if self.scared.get(&p).is_some_and(|t| t.elapsed() < Duration::from_secs(15)) || self.ped_vehicle(p).is_some() || pedguard::has(p, &pedguard::TASKS) != Some(true) {
                continue;
            }
            self.n.call("TASK_FLEE_PED", &[p[0], p[1], from[0], from[1], 0, 0]);
            self.scared.insert(p, Instant::now());
            n += 1;
        }
        n
    }

    /// CLEAR_PED_TASKS(ped, 0, 0): the local player stops getting in (no copy here: a copy's
    /// tasks part is checked where it is cleared).
    fn stop_tasks(&mut self, ped: GameRef) {
        self.n.call("CLEAR_PED_TASKS", &[ped[0], ped[1], 0, 0]);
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
    // - looks: paint (primary, secondary, third colour, paint type) and livery are recipes in
    //   look categories, read and put on with plain natives, carlook.rs (never the script lock).
    // - switches (vehicle_switches): engine, lights, full beam, siren and horn, partly by hash.
    // Not synced, no pair in the table: colour indices (the native the table names
    // GET_VEHICLE_COLOURS fills two vectors the scripts subtract, a size, not colours), mods
    // (SET_VEHICLE_MOD_KIT only), plate text; indicators (setter only).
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
        // The whole fitted list when it can be read (it holds the recipes too), else the recipes.
        let now = Instant::now();
        if self.car_fitted && self.fitted_read.get(&v).is_none_or(|(at, _)| now.duration_since(*at) >= Duration::from_secs(3)) {
            self.fitted_read.retain(|_, (at, _)| now.duration_since(*at) < Duration::from_secs(30));
            self.fitted_read.insert(v, (now, carlook::fitted(v)));
        }
        if let Some(items) = self.fitted_read.get(&v).and_then(|(_, f)| f.clone()) {
            let due = self.fitted_sent.get(&v).is_none_or(|(at, sent)| *sent != items || now.duration_since(*at) >= FITTED_RESEND);
            if due {
                self.fitted_sent.retain(|_, (at, _)| now.duration_since(*at) < Duration::from_secs(60));
                self.fitted_sent.insert(v, (now, items.clone()));
                d.has |= detail::FITTED;
                d.fitted = items;
            }
        } else if let Some(looks) = self.car_looks.read(&mut self.n, v, now) {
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
            VehicleOp::Fitted(ref items) => {
                self.fits.set(v, items.clone(), Instant::now());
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
        let mut items = self.read_worn(ped)?;
        if self.bag_sync && !self.bag_off {
            if self.bag_read.is_none_or(|(t, _)| t.elapsed() >= bag::READ_EVERY) {
                // A marker file is kept while the first read runs: found at the next start, that
                // read stopped the game, and bags are not read again.
                let marker = self.look_marker.as_ref().map(|m| m.with_file_name("vimp-bag-check.tmp"));
                let first = self.bag_read.is_none();
                if first && let Some(m) = &marker {
                    if m.exists() {
                        self.bag_off = true;
                        let _ = std::fs::remove_file(m);
                        ffi::log("vimp: bags: reading your bag stopped the game last time; carried bags are not sent this session");
                        return Some(items);
                    }
                    let _ = std::fs::write(m, b"vimp was reading your outfit's assets\n");
                }
                let r = bag::read_refs(ped).and_then(|refs| bag::carried(&refs));
                if first && let Some(m) = &marker {
                    let _ = std::fs::remove_file(m);
                }
                if r != self.bag_read.and_then(|b| b.1) {
                    ffi::log(&match r {
                        Some(r) => format!("vimp: bags: you carry {:08x}.{:08x}.{:08x}; others will see it", r[0], r[1], r[2]),
                        None => "vimp: bags: you carry no bag".into(),
                    });
                }
                self.bag_read = Some((Instant::now(), r));
            }
            if let Some(r) = self.bag_read.and_then(|b| b.1) {
                // First, so the look's cap never cuts it.
                items.splice(0..0, bag::tag(r));
            }
        }
        Some(items)
    }

    /// The outfit asset an NPC we own was dressed from (`bag::worn_from`), read with the capture
    /// only when the ped still exists and has its clothing part (A126). The first
    /// [`NPC_OUTFIT_MARKED`] reads keep a marker file, as the bag read does: left behind, a read
    /// stopped the game, and NPC outfits are not read that session.
    fn npc_outfit(&mut self, ped: GameRef) -> Option<[u32; 3]> {
        if !self.npc_outfits || self.npc_outfit_off || !self.flag("DOES_ENTITY_EXIST", ped) || self.flag("IS_ENTITY_DEAD", ped) {
            return None;
        }
        let marker = (self.npc_outfit_reads < NPC_OUTFIT_MARKED).then(|| self.look_marker.as_ref().map(|m| m.with_file_name("vimp-npc-outfit-check.tmp"))).flatten();
        if let Some(m) = &marker {
            if m.exists() {
                self.npc_outfit_off = true;
                let _ = std::fs::remove_file(m);
                ffi::log("vimp: outfits: reading an NPC's outfit stopped the game last time; NPC copies keep the game's own look this session");
                return None;
            }
            let _ = std::fs::write(m, b"vimp was reading an NPC's outfit assets\n");
        }
        let r = bag::read_refs(ped).and_then(|refs| bag::worn_from(&refs));
        if let Some(m) = &marker {
            let _ = std::fs::remove_file(m);
        }
        self.npc_outfit_reads += 1;
        r
    }

    fn dress_npc(&mut self, ped: GameRef, outfit: [u32; 3]) {
        if self.npc_outfits {
            self.outfits.set(ped, Some(outfit));
        }
    }

    fn apply_look(&mut self, ped: GameRef, items: &[u64]) {
        let (items, r) = bag::split(items);
        self.dresser.push(ped, &items);
        if self.bag_sync {
            self.bags.set(ped, r);
        }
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

    /// GET_CURRENT_PED_WEAPON, GET_PED_RELATIONSHIP_GROUP_HASH(ped) against the cop group,
    /// GET_CURRENT_TARGET_FOR_PED(ped) -> entity, and the rounds for the weapon. Only for a ped
    /// with its task part (`pedguard::TASKS`): officers in cars and far peds can lack parts.
    fn ped_combat(&mut self, ped: GameRef) -> Option<vimp_client::police::PedCombat> {
        if pedguard::has(ped, &pedguard::TASKS) != Some(true) {
            return None;
        }
        let weapon = self.weapon_in_hand(ped);
        let police = self.n.call("GET_PED_RELATIONSHIP_GROUP_HASH", &[ped[0], ped[1]]).is_some_and(|r| r[0] as u32 == REL_GROUP_COP);
        let target = self.n.call("GET_CURRENT_TARGET_FOR_PED", &[ped[0], ped[1]]).map(|r| [r[0], r[1]]).filter(|t| *t != [0, 0]);
        let ammo = if weapon != 0 { self.ammo(ped, weapon) } else { None };
        Some(vimp_client::police::PedCombat { weapon, target, police, ammo })
    }

    /// TASK_COMBAT_PED(ped, target, 0, 16, 0, 0), on a ped with the parts the task-giving code
    /// reads unchecked (`pedguard`).
    fn task_combat(&mut self, ped: GameRef, target: GameRef) {
        if [&pedguard::TASKS, &pedguard::TASK_GIVE_A, &pedguard::TASK_GIVE_B].iter().any(|p| pedguard::has(ped, p) != Some(true)) {
            return;
        }
        self.n.call("TASK_COMBAT_PED", &[ped[0], ped[1], target[0], target[1], 0, 16, 0, 0]);
    }

    /// GET_MAX_WANTED_LEVEL() / SET_MAX_WANTED_LEVEL(level).
    fn max_wanted(&mut self) -> Option<u8> {
        self.n.call("GET_MAX_WANTED_LEVEL", &[]).map(|r| (r[0] as u32).min(6) as u8)
    }

    fn set_max_wanted(&mut self, level: u8) {
        self.n.call("SET_MAX_WANTED_LEVEL", &[u64::from(level)]);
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

    /// HAS_COLLISION_LOADED_AROUND_ENTITY(ped): the title's call sites pass the entity's two
    /// cells the game's scripts, `v_00828C_0`).
    fn ground_loaded(&mut self) -> bool {
        if !self.teleport_wait {
            return true;
        }
        let Some(ped) = self.ped() else { return true };
        self.n.call("HAS_COLLISION_LOADED_AROUND_ENTITY", &[ped[0], ped[1]]).is_none_or(|r| r[0] & 0xFF != 0)
    }

    /// FREEZE_ENTITY_POSITION(ped, on): as the title's scripts call it (entity, 1).
    fn hold_local(&mut self, on: bool) {
        if !self.teleport_wait {
            return;
        }
        let Some(ped) = self.ped() else { return };
        self.n.call("FREEZE_ENTITY_POSITION", &[ped[0], ped[1], u64::from(on)]);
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

    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_le_bytes(b[off..off + 4].try_into().unwrap())
    }

    #[test]
    fn point_block_and_give_request() {
        let b = point_params(0x6CEC_3DA5, 0x1234_5678);
        assert_eq!(&b[0x08..0x10], &[0xA5, 0x3D, 0xEC, 0x6C, 0x78, 0x56, 0x34, 0x12]);
        assert_eq!((f32_at(&b, 0x10), f32_at(&b, 0x14), f32_at(&b, 0x18)), (POINT_HOLD_PHASE, 0.0, 1.0), "held at the arm-out frame");
        assert_eq!(&b[0x1C..0x20], &0x35B1_D869u32.to_le_bytes(), "upper body filter");
        assert_eq!((f32_at(&b, 0x20), f32_at(&b, 0x24)), (0.15, 0.125), "blends in seconds");
        assert_eq!(&b[0x28..0x2C], &(-1i32).to_le_bytes());
        assert_eq!(b[0x38], 0, "not looped");
        assert_eq!(b[0x40], 1, "a secondary task: the legs keep walking");
        assert_eq!(u64::from_le_bytes(b[0x48..0x50].try_into().unwrap()), 1 << 15);
        assert_eq!(f32_at(&b, 0x50), -1.0);
        assert_eq!(b[0x89], 1, "a held pose");
        let a = give_args([7, 8], 0xCCCA_787D, false);
        assert_eq!((a[0], a[1], a[9]), (7, 8, 0xF80));
        assert_eq!(a[2 + 2] as u32, 0xCCCA_787D, "weapon at +0x10");
        assert_eq!((a[2 + 3] as u32, (a[2 + 3] >> 32) as u32), (1, u32::MAX), "ammo mode 1, no ammo (-1) for a gadget");
        assert_eq!((a[2 + 4] >> 32) as u32, 0xE4DF_46D5, "slot at +0x24");
        assert_eq!(a[2 + 5] as u32, 0, "stowed: equip 0 at +0x28");
        assert_eq!(give_args([7, 8], 1, true)[2 + 5] as u32, 1, "in hand: equip 1");
    }

    /// The give request by item kind: a gun with 9999 ammo, each gadget with none (-1), as the
    /// scripts give them; the rest of the request alike (mode 1, +0x14/+0x20/+0x2C zero, slot
    /// 0xE4DF46D5, equip as asked).
    #[test]
    fn give_request_by_item_kind() {
        let bytes = |a: &[u64; 13]| -> Vec<u8> { a[2..8].iter().flat_map(|c| c.to_le_bytes()).collect() };
        let u32_at = |b: &[u8], off: usize| u32::from_le_bytes(b[off..off + 4].try_into().unwrap());
        for (w, ammo) in [(0x241C_85A2, 9999), (gadget::ROD, u32::MAX), (gadget::BINOCULARS, u32::MAX), (gadget::FLASHLIGHT, u32::MAX)] {
            assert_eq!(give_ammo(w), ammo, "{w:#x}");
            for equip in [false, true] {
                let a = give_args([7, 8], w, equip);
                assert_eq!((a[0], a[1], a[8], a[9], a[10], a[11], a[12]), (7, 8, 0, 0xF80, 0, 0, 0), "{w:#x}: ped, token 0, task type");
                let b = bytes(&a);
                assert!(b[..0x10].iter().all(|&x| x == 0), "{w:#x}: head zero");
                assert_eq!(u32_at(&b, 0x10), w, "item at +0x10");
                assert_eq!(u32_at(&b, 0x14), 0, "no catalog item at +0x14");
                assert_eq!(u32_at(&b, 0x18), 1, "mode 1: the count as given");
                assert_eq!(u32_at(&b, 0x1C), ammo, "{w:#x}: ammo by kind");
                assert_eq!(u32_at(&b, 0x20), 0, "no ammo type at +0x20");
                assert_eq!(u32_at(&b, 0x24), 0xE4DF_46D5, "slot");
                assert_eq!(u32_at(&b, 0x28), u32::from(equip), "equip");
                assert_eq!(u32_at(&b, 0x2C), 0);
            }
        }
    }

    /// Only a finished give whose copy is there and answers "no" is a refusal.
    #[test]
    fn a_refusal_is_a_finished_give_without_the_item() {
        assert!(gadget_refused_by(true, true, Some(false)));
        assert!(!gadget_refused_by(false, true, Some(false)), "timed out");
        assert!(!gadget_refused_by(true, false, None), "copy gone");
        assert!(!gadget_refused_by(true, true, None), "unknown");
        assert!(!gadget_refused_by(true, true, Some(true)), "given");
    }

    /// The copies' weapon calls take the layouts and cell counts the game's scripts use.
    #[test]
    fn task_parts_known_missing_stop_tasks() {
        let p = |tasks, give| TaskParts { tasks, give };
        assert!(p(Some(true), Some(true)).may_give());
        assert!(p(None, None).may_give(), "unknown: given, as before");
        assert!(!p(Some(false), Some(true)).may_give() && !p(Some(false), None).has_tasks());
        assert!(!p(Some(true), Some(false)).may_give() && p(Some(true), Some(false)).has_tasks(), "the item reads need only the task part");
    }

    #[test]
    fn weapon_call_layouts() {
        assert_eq!(hold_args([7, 8], 0xCCCA_787D), [7, 8, 0xCCCA_787D, 1, 0, 0, 0, 4], "at once, attach point 0 (hand)");
        assert_eq!(holster_args([7, 8]), [7, 8, 2, 1], "_HIDE_PED_WEAPONS: 4 cells, 2, at once");
        assert_eq!(weapon_visible_args([7, 8], false), [7, 8, 0, 1, 0], "5 cells: the scripts' hide");
        assert_eq!(weapon_visible_args([7, 8], true), [7, 8, 1, 0, 0]);
        assert_eq!(attach_visible_args([7, 8], 9), [7, 8, 9, 1]);
        for p in [0, 2, 3, 7, 8, 9, 10] {
            assert!(BODY_POINTS.contains(&p), "attach point {p} shown");
        }
        assert_eq!(READ_POINTS, [0, 2, 3, 9, 10]);
    }

    /// Without the game, drawing and putting away still keep the held weapon and schedule one
    /// read-back per copy; weapon_hide hides and shows again.
    #[test]
    fn draw_and_put_away_schedule_a_check() {
        let mut g = LarpGame::new();
        g.ped_weapon([1, 2], 0);
        assert_eq!(g.held.get(&[1, 2]), Some(&UNARMED), "put away: unarmed");
        assert_eq!(g.weapon_checks.len(), 1);
        assert_eq!(g.weapon_checks[0].1, 0, "checked as put away");
        assert!(g.hidden.is_empty(), "weapon_hide off: nothing hidden");
        g.ped_weapon([1, 2], 0x5875_B5DC);
        assert_eq!(g.held.get(&[1, 2]), Some(&0x5875_B5DC));
        assert_eq!(g.weapon_checks.len(), 1, "one check per copy, the latest");
        assert_eq!(g.weapon_checks[0].1, 0x5875_B5DC);
        g.weapon_hide = true;
        g.ped_weapon([1, 2], UNARMED);
        assert!(g.hidden.contains(&[1, 2]), "hidden when put away");
        g.ped_weapon([1, 2], 0x5875_B5DC);
        assert!(g.hidden.is_empty(), "shown again when drawn");
        g.weapon_checks[0].2 = Instant::now();
        g.pump_weapon_checks();
        assert!(g.weapon_checks.is_empty(), "due checks are taken (the copy is gone here)");
    }

    /// Without larp nothing is given: a loadout's gives end (failed) and its line is logged, the
    /// queue empties.
    #[test]
    fn a_loadout_ends_without_larp() {
        let mut g = LarpGame::new();
        let s = g.stow_weapons([1, 2], &[0x5875_B5DC, 0x6B99_2EEE, 0, UNARMED]);
        assert_eq!((s.given, s.had, s.failed), (2, 0, 0), "queued; zero and unarmed left out");
        assert_eq!(g.stow_queue.len(), 2);
        g.pump_spawns();
        assert!(g.stow_queue.is_empty() && g.stowing.is_empty() && g.giving.is_empty());
    }

    /// A gadget is given like a gun; without larp the give is off, so it falls back to the prop:
    /// the copy's guns put away and its prop asked for, and later draws of it go straight to the
    /// prop. The request fails cleanly without larp and nothing stays tracked. Off, a gadget is
    /// only given.
    #[test]
    fn a_gadget_is_given_and_falls_back_to_a_prop() {
        let mut g = LarpGame::new();
        g.ped_weapon([1, 2], gadget::ROD);
        assert!(g.give_off, "the give was tried (and larp is missing)");
        assert_eq!(g.held.get(&[1, 2]), Some(&UNARMED), "fallback: guns put away");
        assert!(g.giving.is_empty() && g.give_retry.is_empty() && !g.given.contains(&([1, 2], gadget::ROD)));
        assert_eq!(g.gadgets.len(), 1);
        assert_eq!(g.spawns.len(), 1, "one prop asked for");
        assert_eq!(g.spawns[0].kind, EntityKind::Object);
        assert_eq!(g.spawns[0].model, vimp_proto::model::model_key("w_sports_fishingrod_01_rod_01"));
        assert_eq!(g.weapon_checks.len(), 1);
        assert_eq!(g.weapon_checks[0].1, 0, "checked as put away");
        g.ped_weapon([1, 2], gadget::ROD);
        assert_eq!(g.spawns.len(), 1, "the same gadget again asks nothing more");
        assert_eq!(g.held.get(&[1, 2]), Some(&UNARMED));
        g.pump_spawns();
        assert_eq!(g.gadgets.len(), 0, "failed without larp: nothing tracked");
        assert!(g.spawns.is_empty() && g.finished.is_empty(), "no request left behind");
        let mut off = LarpGame::new();
        off.gadget_props = false;
        off.ped_weapon([1, 2], gadget::ROD);
        assert_eq!(off.held.get(&[1, 2]), Some(&gadget::ROD), "off: held as a weapon");
        assert!(off.spawns.is_empty() && off.gadgets.len() == 0);
    }

    /// A gadget the game refused before goes straight to the prop without a give; a gun drawn
    /// next drops the prop; the fallback leaves alone a copy that holds something else by then.
    #[test]
    fn a_refused_gadget_is_a_prop_and_a_gun_drops_it() {
        let mut g = LarpGame::new();
        g.gadget_refused.insert(gadget::FLASHLIGHT);
        g.ped_weapon([1, 2], gadget::FLASHLIGHT);
        assert!(!g.give_off, "no give tried");
        assert!(g.given.is_empty() && g.giving.is_empty() && g.give_retry.is_empty());
        assert_eq!(g.gadgets.len(), 1, "the prop at once");
        assert_eq!(g.spawns[0].model, vimp_proto::model::model_key("w_kit_torch_01"));
        assert_eq!(g.held.get(&[1, 2]), Some(&UNARMED));
        g.ped_weapon([1, 2], 0x5875_B5DC);
        assert_eq!(g.gadgets.len(), 0, "a gun drops the prop");
        assert_eq!(g.held.get(&[1, 2]), Some(&0x5875_B5DC));
        g.gadget_fallback([1, 2], gadget::BINOCULARS, "late");
        assert_eq!(g.gadgets.len(), 0, "not held any more: no prop");
        assert_eq!(g.held.get(&[1, 2]), Some(&0x5875_B5DC), "the hand left alone");
        g.gadget_fallback([1, 2], 0x5875_B5DC, "a gun");
        assert_eq!(g.gadgets.len(), 0, "a gun never becomes a prop");
    }

    #[test]
    fn point_clips() {
        assert_eq!(vimp_proto::model::model_key("player_story000_01"), JASON);
        assert_eq!(vimp_proto::model::model_key("player_story000_00"), LUCIA);
        assert_eq!(point_clip(JASON, true).1, "j_neutr_point_frontmid_r_001");
        // The dictionaries' hashes as the scripts have them.
        assert_eq!(vimp_proto::model::joaat(point_clip(JASON, true).0), 0x6CEC_3DA5);
        assert_eq!(vimp_proto::model::joaat(point_clip(LUCIA, false).0), 0xB339_6858);
        assert_eq!(vimp_proto::model::joaat("upperbody_filter"), UPPERBODY_FILTER);
        assert_eq!(point_clip(LUCIA, false).1, "lu_neutr_point_frontmid_r_001");
        assert_eq!(point_clip(1, true), ("gameplay@gestures@amb@male@common@silent@standing", "m_pos_point_frontmid_r_001"));
        assert_eq!(point_clip(1, false), ("gameplay@gestures@amb@female@common@silent@standing", "f_cheer_point_fronthigh_r_001"));
    }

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
