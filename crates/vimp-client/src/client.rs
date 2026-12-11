//! The client core: joins a server, downloads and checks its client resources, streams the
//! local player, shows remote players and networked entities through the [`Game`] trait,
//! and runs the UI. Client scripts plug in through [`ClientScripts`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use vimp_net::{Channel, ConnId, Event, Host};
use vimp_proto::joincode::{JoinTarget, parse_join};
use vimp_proto::{
    BagId, ClientMsg, CoopMsg, EntityKind, EntityState, FileInfo, PROTOCOL_VERSION, PlayerState, QUICK_CHAT, ResourceInfo, SERVER_ID,
    ServerMsg, Value, VehicleDetail, Victim, entity_flags, file_hash, flags, manifest_hash, vehicle_flags,
};

use crate::combat::{self, CombatConfig, HealthTrack};
use crate::coop::{self as co, CoopConfig, CoopState};
use crate::police;
use crate::population::{self, PopulationConfig, Role};

use crate::game::{Game, GameRef, SpawnStatus, Ticket, valid};
use crate::interp::Buffer;
use crate::motion::{self, JumpDetector, MotionConfig, RemoteMotion};
use crate::transport::ClientNet;
use crate::ui::{Status, Ui, UiAction};
use crate::world::{ClientWorld, EntityInfo, PlayerInfo, ScriptRequest};
use crate::look::{AppearanceConfig, LookSender, RemoteLook};
use crate::loadout::{LoadoutConfig, LoadoutSender, RemoteLoadout};
use crate::vehicle::{self as veh, RemoteVehicle, VehicleConfig};
use crate::worldsync::{WorldClient, WorldConfig};

pub type CShared = Rc<RefCell<ClientWorld>>;
pub type SharedGame = Rc<RefCell<dyn Game>>;

/// A downloaded client resource: its files by path.
#[derive(Debug, Clone)]
pub struct LoadedResource {
    pub name: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// The resource side of the client (vimp-script implements it).
pub trait ClientScripts {
    /// The server's resources, after the join handshake, in server order.
    fn start(&mut self, _w: &CShared, _resources: Vec<LoadedResource>) {}
    fn resource_started(&mut self, _w: &CShared, _r: LoadedResource) {}
    fn resource_stopped(&mut self, _w: &CShared, _name: &str) {}
    fn net_event(&mut self, _w: &CShared, _name: &str, _payload: &[u8], _source: u16) {}
    /// Local game events the core raises (`playerJoined`, `onClientMapStart`...): a name and
    /// arguments.
    fn local_event(&mut self, _w: &CShared, _name: &str, _args: Vec<Value>) {}
    fn tick(&mut self, _w: &CShared, _now_ms: u64) {}
    /// A command typed in chat (without '/'); true if a client script handled it.
    fn command(&mut self, _w: &CShared, _line: &str) -> bool {
        false
    }
    fn stop_all(&mut self, _w: &CShared) {}
    /// A key while a script page (NUI-lite) has focus; true if taken.
    fn key(&mut self, _w: &CShared, _vk: u32, _down: bool, _shift: bool) -> bool {
        false
    }
    /// The side panel a script page wants shown (NUI-lite), if any.
    fn page(&mut self) -> Option<String> {
        None
    }
    fn wants_focus(&self) -> bool {
        false
    }
}

pub struct NoClientScripts;
impl ClientScripts for NoClientScripts {}

#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub name: String,
    pub password: String,
    pub default_port: u16,
    /// Local player state and owned entities, per second.
    pub send_rate: u32,
    pub interp_delay_ms: i64,
    /// Where downloaded files are kept by hash (None: memory only).
    pub cache_dir: Option<PathBuf>,
    /// The rendezvous service for room codes.
    pub rendezvous: Option<SocketAddr>,
    /// The connection keeps itself alive (acks, heartbeats) through long game frames, up to this
    /// long without a tick; past it, the server is left to time a frozen game out.
    pub game_stall: std::time::Duration,
    /// Remote peds further than this many metres from their target are teleported.
    pub snap_distance: f32,
    /// How remote players and replica vehicles move (vimp.ini: remote_motion, jumps,
    /// vehicle_smoothing...).
    pub motion: MotionConfig,
    /// Weapons, shots and damage (vimp.ini: combat, friendly_fire).
    pub combat: CombatConfig,
    /// Shared ambient peds and traffic (vimp.ini: population...).
    pub population: PopulationConfig,
    /// The server's time and weather (vimp.ini: world_sync).
    pub world: WorldConfig,
    /// Other players' clothing and hair on their replicas (vimp.ini: appearance...).
    pub appearance: AppearanceConfig,
    /// Vehicles' switches and details: colours, damage, lock, health (vimp.ini: vehicle_details).
    pub vehicles: VehicleConfig,
    /// Co-op: compass, blips, shared wanted level, shared props, story co-op (vimp.ini).
    pub coop: CoopConfig,
    /// Others' copies carry the weapons their players carry (vimp.ini: share_loadout).
    pub loadout: LoadoutConfig,
    /// Held on foot, the player points and others' copies of it too (a VK code; 0 off;
    /// vimp.ini: point_key).
    pub point_key: u32,
    /// The bug-report capture key (a VK code; 0 off; vimp.ini: capture_key) and the folder the
    /// files go to (None: no captures).
    pub capture_key: u32,
    pub capture_dir: Option<std::path::PathBuf>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            name: "player".into(),
            password: String::new(),
            default_port: 30120,
            send_rate: 20,
            interp_delay_ms: 100,
            cache_dir: None,
            rendezvous: None,
            game_stall: GAME_STALL,
            snap_distance: 6.0,
            motion: MotionConfig::default(),
            combat: CombatConfig::default(),
            population: PopulationConfig::default(),
            world: WorldConfig::default(),
            appearance: AppearanceConfig::default(),
            vehicles: VehicleConfig::default(),
            coop: CoopConfig::default(),
            loadout: LoadoutConfig::default(),
            point_key: 0x42,
            capture_key: crate::capture::DEFAULT_KEY,
            capture_dir: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Idle,
    LookingUp { code: String, since_ms: u64 },
    Connecting,
    Downloading,
    Ready,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Slot {
    None,
    Spawning { ticket: Ticket, model: u64 },
    Live { entity: GameRef, model: u64, ours: bool },
    /// Spawn failed; try again after this time.
    Retry { at_ms: u64 },
}

/// A ped moved by tasks (remote players, ped clones): placed yet; the next re-task, whether it
/// was last sent moving, the JUMPING flag last seen, and the end of a jump being played (no
/// re-tasks until then).
#[derive(Debug, Clone, Copy, Default)]
struct Foot {
    placed: bool,
    next_task_ms: u64,
    moving: bool,
    /// The gait it was last tasked at, and since when it is off by more than `ped_snap` (stuck).
    blend: Option<f32>,
    /// A different gait the plan asks for while moving, and since when ([`GAIT_HOLD_MS`]).
    pending: Option<(f32, u64)>,
    off_since: Option<u64>,
    was_jumping: bool,
    jump_until_ms: u64,
    /// The CLIMBING flag last seen.
    was_climbing: bool,
    /// Kept at its player's height (on a car, a wall: [`motion::HeightRule`]).
    height: motion::HeightRule,
    /// Stance (`stance_sync`): knocked down as its player fell, crouched; the next duck while it
    /// stands crouched.
    down: bool,
    crouched: bool,
    duck_next_ms: u64,
    /// Standing off its player's spot ([`motion::StandRule`]).
    stand: motion::StandRule,
}

/// A remote player's ped getting into (`net` the vehicle's net id, `seat`) or out of (`leaving`)
/// `vehicle` by the game's task since `since_ms`; put in or out at once if it takes too long.
#[derive(Debug, Clone, Copy)]
struct Boarding {
    vehicle: GameRef,
    net: u32,
    seat: i8,
    leaving: bool,
    since_ms: u64,
}

/// A remote ped this near its player's vehicle walks to it and gets in (m); further, or when it
/// takes longer than [`ENTER_MS`] or the car goes [`BOARD_LOST_M`] away, it is put in its seat.
/// Another player's gunfire sends this game's pedestrians within this many metres of the shooter
/// running, at most once in [`SCARE_EVERY_MS`] for each shooter.
const SCARE_RADIUS_M: f32 = 30.0;
const SCARE_EVERY_MS: u64 = 1000;
/// A teleport longer than this (m) waits for the ground ([`Client::teleport`]), at most
/// [`LANDING_MS`].
const LONG_TELEPORT_M: f32 = 150.0;
const LANDING_MS: u64 = 10_000;
const BOARD_NEAR_M: f32 = 10.0;
const BOARD_LOST_M: f32 = 15.0;
const ENTER_MS: u64 = 6000;
/// Getting out: put out at once if still inside after this (ms).
const LEAVE_MS: u64 = 4000;

struct Remote {
    buf: Buffer<PlayerState>,
    ped: Slot,
    seated: Option<(u32, i8)>,
    foot: Foot,
    /// Combat: the weapon put in its hand, whether it is shown aiming, its health here.
    weapon: u32,
    aiming: bool,
    /// The gadget use last applied to the copy: its flashlight lit, its item-interaction state.
    gadget: (bool, u32),
    health: HealthTrack,
    /// Seated: the next check that it still is.
    next_seat_check_ms: u64,
    /// Getting into or out of a vehicle by the game's own task ([`Boarding`]).
    boarding: Option<Boarding>,
    /// What the player wears, and the replica dressed in it.
    look: RemoteLook,
    /// The weapons the player carries, and the copy given them.
    loadout: RemoteLoadout,
    /// The copy is shown pointing.
    pointing: bool,
    /// Its replica seen gone: when, the last few times (a guard against making it again and again).
    lost_ms: std::collections::VecDeque<u64>,
}

/// A replica ped seen gone this many times within [`LOST_WINDOW_MS`] is not made again for [`LOST_PAUSE_MS`]:
/// a game whose references go bad (2026-12-08: under another script thread every check said gone) would
/// otherwise stack copy after copy of the player.
const LOST_MAX: usize = 3;
/// How near (m) a friend's car must be to get in it (`/board`).
const BOARD_RANGE_M: f32 = 15.0;
const LOST_WINDOW_MS: u64 = 10_000;
const LOST_PAUSE_MS: u64 = 30_000;

impl Remote {
    fn new(buf: Buffer<PlayerState>) -> Self {
        Self {
            buf,
            ped: Slot::None,
            seated: None,
            foot: Foot::default(),
            weapon: 0,
            aiming: false,
            gadget: (false, 0),
            health: HealthTrack::default(),
            next_seat_check_ms: 0,
            boarding: None,
            look: RemoteLook::default(),
            loadout: RemoteLoadout::default(),
            pointing: false,
            lost_ms: std::collections::VecDeque::new(),
        }
    }
}

/// What a player does with the gadget in hand, as its copy is to show it: the flashlight lit
/// ([`flags::LIGHT_ON`]) and the item-interaction state (the rod's stages). Nothing while seated.
fn gadget_use(s: &PlayerState, seated: bool) -> (bool, u32) {
    if seated || s.vehicle != 0 {
        return (false, 0);
    }
    (s.has(flags::LIGHT_ON), s.item_state)
}

/// A replayed jump is left alone this long (ms).
const JUMP_PLAY_MS: u64 = 800;
/// A climb or vault plays this long before the copy is re-tasked.
const CLIMB_PLAY_MS: u64 = 1500;
/// A moving ped changes gait (run <-> sprint, catch-up) only once the new one has been wanted this
/// long: faster gaits after GAIT_UP_MS, slower ones after GAIT_HOLD_MS. Each change re-tasks it at another move blend, and the game starts the locomotion over:
/// a runner trailing by about the catch-up distance flipped gait every few frames and stood still
/// for 0.3-0.5 s each time (2026-12-08 trace: 84% of its stops came within 600 ms of a change).
const GAIT_HOLD_MS: u64 = 600;
const GAIT_UP_MS: u64 = 250;

struct NetEnt {
    kind: EntityKind,
    model: u64,
    owner: u16,
    slot: Slot,
    buf: Buffer<EntityState>,
    spawn_pos: [f32; 3],
    heading: f32,
    placed: bool,
    /// Vehicle smoothing: since when it has been off its track (for the stuck snap).
    off_since: Option<u64>,
    /// Combat: its health here against its owner's.
    health: HealthTrack,
    /// A ped clone: its walking, and the vehicle (net id) and seat it sits in here.
    foot: Foot,
    seated: Option<(u32, i8)>,
    /// Owned: states made, for the distance-scaled send rate; the rotation last sampled and the
    /// angular velocity from it.
    sends: u32,
    last_rot: Option<([f32; 3], u64)>,
    ang_vel: [f32; 3],
    /// A replica vehicle: the last frame it was steered (for frame-rate independent easing),
    /// and whether its engine was started here.
    last_drive_ms: Option<u64>,
    engine: bool,
    /// A replica vehicle: its owner's detail and what its replica shows. Owned: when its detail
    /// is next read and sent.
    vehicle: RemoteVehicle,
    next_detail_ms: u64,
    /// A replica vehicle made undamageable here (`Game::guard_replica`).
    guarded: bool,
    /// A placed replica vehicle left alone because it stands where its owner's does.
    resting: bool,
    /// A replica vehicle in the air with its gravity off ([`hold_in_air`]).
    floating: bool,
    /// A ped replica knocked down here because its original is down ([`entity_flags::DOWN`]).
    down: bool,
    /// A blended replica vehicle: its blender ([`motion::LinBlend`]) and the velocity set on it last tick.
    lin: motion::LinBlend,
    last_set_vel: Option<[f32; 3]>,
    /// The share of a set velocity a blended car still has a tick later (its own brakes and drag; GTA V's
    /// clones are driven by their owner's synced inputs, ours are not), averaged.
    kept_avg: f32,
    /// Another player's vehicle: whether this game was searched for a twin (the same car, here
    /// already) before a replica is made, and whether one was found and stands for it.
    twin_checked: bool,
    adopted: bool,
    /// One of our shared ambient entities: when its state is next sent (population `rate_ms`).
    next_pop_send_ms: u64,
    /// Owned: since when its reference reads as gone from our game (see [`GONE_LET_GO_MS`]).
    unread_since: Option<u64>,
}

/// An entity of ours whose reference reads as gone this long is let go (deleted for everyone).
const GONE_LET_GO_MS: u64 = 3000;
/// A wreck's copy farther than this (m) from its owner's is put where that is.
const WRECK_SNAP_M: f32 = 2.0;

/// Shared by the launcher and the game plugin, next to vimp.asi.
pub const RESOURCE_CACHE_DIR: &str = "vimp-cache";

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
/// See [`ClientConfig::game_stall`]: longer than any loading pause, short enough that a hung game
/// leaves the others' screens within a minute or so.
pub const GAME_STALL: Duration = Duration::from_secs(60);
// Room resolution and handshake can precede the server's 60-second deferral window.
const PREFETCH_MANIFEST_TIMEOUT: Duration = Duration::from_secs(85);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceProgress {
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

impl ResourceProgress {
    pub fn fraction(self) -> f32 {
        if self.files_done == self.files_total {
            1.0
        } else if self.bytes_total > 0 {
            // Leave room for hash verification and empty files at the end of the download.
            (self.bytes_done as f32 / self.bytes_total as f32).min(0.999)
        } else {
            self.files_done as f32 / self.files_total as f32
        }
    }
}

#[derive(Default)]
struct Prefetch {
    progress: Option<ResourceProgress>,
    complete: bool,
}

fn write_cache(path: &Path, data: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension(format!("tmp-{}-{}", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
    let mut file = std::fs::File::create_new(&temp)?;
    let written = file.write_all(data);
    drop(file);
    let result = written.and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Uses the regular join handshake to cache its advertised client files. The temporary
/// connection closes before acknowledging resource readiness, so no player enters the game.
pub fn prefetch_resources(
    cfg: ClientConfig,
    target: &str,
    mut report: impl FnMut(ResourceProgress),
    cancelled: impl Fn() -> bool,
) -> Result<ResourceProgress, String> {
    if cfg.cache_dir.is_none() {
        return Err("a resource cache is required before starting the game".into());
    }
    if cancelled() {
        return Err("resource download cancelled".into());
    }
    let game = Rc::new(RefCell::new(crate::stub::StubGame::new(0, [0.0; 3])));
    let mut client = Client::new(cfg, game, Box::new(NoClientScripts));
    client.prefetch = Some(Prefetch::default());
    client.join(target);
    let start = Instant::now();
    let mut last = None;
    loop {
        if cancelled() {
            client.disconnect("resource download cancelled");
            return Err("resource download cancelled".into());
        }
        client.tick();
        if let Phase::Failed(why) = &client.phase {
            return Err(why.clone());
        }
        let state = client.prefetch.as_ref().expect("prefetch client");
        if let Some(progress) = state.progress {
            if last != Some(progress) {
                report(progress);
                last = Some(progress);
            }
            if state.complete {
                client.disconnect("resource download complete");
                return Ok(progress);
            }
        } else if start.elapsed() >= PREFETCH_MANIFEST_TIMEOUT {
            client.disconnect("no resource list");
            return Err("the server did not send its resource list".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
const DOWNLOAD_FILE_WINDOW: usize = 8;

struct Partial {
    resource: String,
    path: String,
    info: FileInfo,
    data: Vec<u8>,
    done: bool,
    requested: bool,
    /// Asked for again while an earlier request for this path was on its way (a resource restarted
    /// mid-download): the rest of that earlier transfer, an older version, may still arrive first
    /// and is let go instead of ending the session.
    superseded: bool,
}

pub struct Client {
    pub cfg: ClientConfig,
    pub game: SharedGame,
    pub world: CShared,
    pub ui: Ui,
    scripts: Box<dyn ClientScripts>,
    net: Option<ClientNet>,
    conn: ConnId,
    pub phase: Phase,
    server: Option<SocketAddr>,
    started: Instant,
    remotes: BTreeMap<u16, Remote>,
    /// When the next "your vehicle is not sent" line may be logged.
    next_vehicle_warn_ms: u64,
    /// A long teleport waiting for the ground: when it began ([`Client::teleport`]).
    landing: Option<u64>,
    /// The next look at the seat the local player is getting into ([`Client::jack_guard`]).
    next_jack_check_ms: u64,
    /// The car the jack guard acted on during this getting-in, and whether it seated the player
    /// there: once an entry, forgotten when the getting-in ends ([`Client::jack_guard`]).
    jack_entry: Option<(GameRef, bool)>,
    /// When each remote player's gunfire last sent this game's pedestrians running.
    scared_by: HashMap<u16, u64>,
    /// Shots sent, players whose shots arrived, and damage reports applied here (for the log).
    shots_sent: u32,
    shots_seen: HashSet<u16>,
    damage_in: u32,
    /// States of the vehicle we sit in sent since the last report, and when the next report is.
    my_vehicle_sent: u32,
    /// The last cars the local player sat in: never removed to make room for a copy.
    used_vehicles: Vec<GameRef>,
    next_vehicle_report_ms: u64,
    ents: BTreeMap<u32, NetEnt>,
    /// EntityCreate sent: local id -> the game entity it is for.
    pending_creates: HashMap<u32, GameRef>,
    resources: Vec<ResourceInfo>,
    manifest: [u8; 16],
    downloads: Vec<Partial>,
    /// Files of a resource stopped while they were on their way: (resource, path).
    stopped_downloads: HashSet<(String, String)>,
    download_progress: Option<Instant>,
    prefetch: Option<Prefetch>,
    last_send_ms: u64,
    shown_menu: Option<String>,
    shown_hud: Option<String>,
    /// Where the session stands (logged; not shown in game, as it may hold an address).
    pub status_line: String,
    pub hosting: bool,
    /// The player left the session (Disconnect, `/disconnect`): the embedder stops hosting too.
    pub left_session: bool,
    rv_sent_ms: u64,
    /// Script spawns waiting to exist: (ticket, kind, model, pos, heading, local id, networked).
    script_spawns: Vec<(Ticket, EntityKind, u64, [f32; 3], f32, u32, bool)>,
    /// The local player's jumps, sent as flags::JUMPING.
    jump: JumpDetector,
    /// The jump being sent was logged (one line a jump).
    jump_logged: bool,
    /// Entities other plugins made (VI Menu's spawns), to announce on the next tick.
    external: Vec<(GameRef, EntityKind)>,
    /// Those announced: deleted for everyone when they stop existing here.
    shared: HashSet<GameRef>,
    /// The last shot sent (ms), for the shot rate cap.
    last_shot_ms: Option<u64>,
    /// What the local player did lately that can hurt a replica (shots, the car it drives).
    blame: combat::Blame,
    /// Police across players (`crate::police`): as a population host, its armed peds, when they
    /// are next looked at, and the officers sent after wanted followers; as a follower, the armed
    /// copies, the maximum wanted level kept at 0 while the host is wanted, and bullets fired.
    police_armed: HashMap<u32, police::Armed>,
    police_scan_ms: u64,
    dispatch: police::Dispatch,
    police_copies: HashMap<u32, police::Copy>,
    watcher: police::Watcher,
    police_bullets: u32,
    /// NPC outfits: as a host, which shared peds' outfits are read and what was sent; as anyone
    /// else, the outfit each NPC copy should wear and the copy last dressed from it.
    outfit_reads: population::OutfitReads,
    npc_outfits: HashMap<u32, ([u32; 3], Option<GameRef>)>,
    last_capture_ms: Option<u64>,
    /// Population: our role, our game's ambient entities found (by probing), those asked to be
    /// networked, those networked (net id -> entity), the probe cycle and the next selection.
    pub role: Role,
    pop_known: HashMap<GameRef, EntityKind>,
    pop_pending: HashSet<GameRef>,
    pop_live: HashMap<u32, GameRef>,
    probe_cursor: usize,
    next_pop_pass_ms: u64,
    /// The host's next choice of what to share (every `rate_ms`).
    next_pop_select_ms: u64,
    /// Replicas the game failed to make, logged (the first few).
    spawn_fails_told: u32,
    /// The game lists its entities (`Game::ambient_near`): no probing. Tried first; off when it
    /// answers `None`.
    pop_listed: bool,
    /// A follower's own ambient entities listed near it, deleted a few a frame.
    pop_doomed: Vec<(GameRef, EntityKind)>,
    /// A listing under way: the game's entities still to check, and those found near so far
    /// (checking all ~600 in one tick held the script thread up to 178 ms, 2026-12-08).
    pop_scan: Vec<(GameRef, EntityKind)>,
    pop_scan_found: Vec<(GameRef, EntityKind)>,
    pop_scanning: bool,
    /// The kind the next listing is of (peds and vehicles take turns).
    pop_list_vehicles: bool,
    /// Population status for the log every 15 s: own ambient entities deleted (follower), and when
    /// the next line is due.
    pop_deleted: u32,
    next_pop_report_ms: u64,
    /// Host churn since the last status line: entities shared, let go, and found despawned.
    pop_shared_n: u32,
    pop_dropped_n: u32,
    pop_gone_n: u32,
    /// Arrivals and copy errors per player and entity, for the `vimp: net:` lines.
    pub net_stats: crate::netstats::NetStats,
    /// How often the tick runs and what its parts take (`vimp: tick:` lines).
    pub tick_times: crate::netstats::TickTimes,
    next_net_report_ms: u64,
    /// Time and weather: the server's, applied here (or ours, reported).
    pub sync: WorldClient,
    /// Appearance: our look as last sent.
    looks: LookSender,
    /// Loadout: our carried weapons as last sent.
    loadouts: LoadoutSender,
    /// The point key is held (pressed while nothing else took the keyboard), and the local
    /// player is pointing (the gesture started: sent as `flags::POINTING`).
    point_down: bool,
    pointing: bool,
    /// Where the local player points (sent as `PlayerState::aim` with POINTING).
    point_aim: [f32; 3],
    /// Co-op state (wanted levels, summons, votes, blips, props being looked through).
    coop: CoopState,
}

impl Client {
    pub fn new(cfg: ClientConfig, game: SharedGame, scripts: Box<dyn ClientScripts>) -> Self {
        Self {
            cfg,
            game,
            world: Rc::new(RefCell::new(ClientWorld::default())),
            ui: Ui::default(),
            scripts,
            net: None,
            conn: 0,
            phase: Phase::Idle,
            server: None,
            started: Instant::now(),
            remotes: BTreeMap::new(),
            next_vehicle_warn_ms: 0,
            next_jack_check_ms: 0,
            jack_entry: None,
            landing: None,
            scared_by: HashMap::new(),
            shots_sent: 0,
            shots_seen: HashSet::new(),
            damage_in: 0,
            my_vehicle_sent: 0,
            used_vehicles: Vec::new(),
            next_vehicle_report_ms: 0,
            ents: BTreeMap::new(),
            pending_creates: HashMap::new(),
            resources: Vec::new(),
            manifest: [0; 16],
            downloads: Vec::new(),
            stopped_downloads: HashSet::new(),
            download_progress: None,
            prefetch: None,
            last_send_ms: 0,
            shown_menu: None,
            shown_hud: None,
            status_line: "not connected".into(),
            hosting: false,
            left_session: false,
            rv_sent_ms: 0,
            script_spawns: Vec::new(),
            jump: JumpDetector::default(),
            jump_logged: false,
            external: Vec::new(),
            shared: HashSet::new(),
            last_shot_ms: None,
            blame: combat::Blame::default(),
            police_armed: HashMap::new(),
            police_scan_ms: 0,
            dispatch: police::Dispatch::default(),
            police_copies: HashMap::new(),
            watcher: police::Watcher::default(),
            police_bullets: 0,
            outfit_reads: population::OutfitReads::default(),
            npc_outfits: HashMap::new(),
            last_capture_ms: None,
            role: Role::Solo,
            pop_known: HashMap::new(),
            pop_pending: HashSet::new(),
            pop_live: HashMap::new(),
            probe_cursor: 0,
            next_pop_pass_ms: 0,
            next_pop_select_ms: 0,
            spawn_fails_told: 0,
            pop_listed: true,
            pop_doomed: Vec::new(),
            pop_scan: Vec::new(),
            pop_scan_found: Vec::new(),
            pop_scanning: false,
            pop_list_vehicles: false,
            pop_deleted: 0,
            next_pop_report_ms: 0,
            pop_shared_n: 0,
            pop_dropped_n: 0,
            pop_gone_n: 0,
            net_stats: Default::default(),
            tick_times: Default::default(),
            next_net_report_ms: 0,
            sync: WorldClient::new(),
            looks: LookSender::default(),
            loadouts: LoadoutSender::default(),
            point_down: false,
            pointing: false,
            point_aim: [0.0; 3],
            coop: CoopState::default(),
        }
    }

    /// An interpolation buffer with the configured delay (adaptive unless turned off).
    fn new_buf<S: crate::interp::Sample>(&self) -> Buffer<S> {
        let mut b = Buffer::new(self.cfg.interp_delay_ms);
        b.adaptive = self.cfg.motion.adaptive_delay;
        b
    }

    pub fn set_scripts(&mut self, scripts: Box<dyn ClientScripts>) {
        self.scripts = scripts;
    }

    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn player_id(&self) -> Option<u16> {
        (self.phase == Phase::Ready).then(|| self.world.borrow().me)
    }

    /// An entity another plugin made (VI Menu's vehicle spawns): networked from the next tick,
    /// owned by us, as a world vehicle we drive is. False when not playing.
    pub fn network_entity(&mut self, entity: GameRef, kind: EntityKind) -> bool {
        if self.phase != Phase::Ready || !valid(entity) {
            return false;
        }
        if !self.external.iter().any(|(r, _)| *r == entity) {
            self.external.push((entity, kind));
        }
        true
    }

    /// Every 15 s: a `vimp: net:` line per other player and per entity of theirs heard from (their
    /// update rate here, gaps, and how far our copy was from where it should be).
    fn net_report(&mut self, now_ms: u64) {
        if now_ms < self.next_net_report_ms {
            return;
        }
        let secs = if self.next_net_report_ms == 0 { 15.0 } else { (now_ms - self.next_net_report_ms + 15_000) as f32 / 1000.0 };
        self.next_net_report_ms = now_ms + 15_000;
        let mut lines = Vec::new();
        {
            let w = self.world.borrow();
            for (id, a) in self.net_stats.players.iter_mut() {
                if a.is_empty() {
                    continue;
                }
                let name = w.players.get(id).map_or("?", |p| p.name.as_str());
                lines.push(format!("vimp: net: player {name} [{id}]: {}", a.report(secs)));
            }
            for (id, a) in self.net_stats.entities.iter_mut() {
                if a.is_empty() {
                    continue;
                }
                let (kind, owner) = w.entities.get(id).map_or((None, 0), |e| (Some(e.kind), e.owner));
                lines.push(format!("vimp: net: {kind:?} {id} of player {owner}: {}", a.report(secs)));
            }
        }
        lines.push(format!("vimp: tick: {}", self.tick_times.report(secs)));
        self.net_stats.players.retain(|id, _| self.remotes.contains_key(id));
        self.net_stats.entities.retain(|id, _| self.ents.contains_key(id));
        for l in lines {
            self.log(&l);
        }
    }

    fn log(&self, line: &str) {
        self.game.borrow_mut().log(line);
    }

    fn set_status(&mut self, s: impl Into<String>) {
        self.status_line = s.into();
        let line = self.status_line.clone();
        self.log(&format!("vimp: {line}"));
    }

    /// Joins what the user typed: `ip:port`, an IP, an address code or a room code.
    pub fn join(&mut self, text: &str) {
        match parse_join(text, self.cfg.default_port) {
            Some(JoinTarget::Addr(a)) => self.connect(a),
            Some(JoinTarget::Room(code)) => {
                let Some(rv) = self.cfg.rendezvous else {
                    self.fail("room codes need a rendezvous service (rendezvous= in vimp.ini)");
                    return;
                };
                self.disconnect("joining another server");
                match Host::client("0.0.0.0:0".parse().expect("constant")).and_then(|h| ClientNet::new(h, self.cfg.game_stall)) {
                    Ok(h) => {
                        h.with_host(|h| h.send_oob(rv, format!("rv lookup {code}").as_bytes()));
                        self.net = Some(h);
                        let now = self.now_ms();
                        self.rv_sent_ms = now;
                        self.set_status(format!("looking up room {code}..."));
                        self.phase = Phase::LookingUp { code, since_ms: now };
                    }
                    Err(e) => self.fail(&format!("no socket: {e}")),
                }
            }
            None => self.fail(&format!("not an address or code: {text}")),
        }
    }

    pub fn connect(&mut self, addr: SocketAddr) {
        self.disconnect("joining another server");
        let bind = if addr.ip().is_loopback() { "127.0.0.1:0" } else { "0.0.0.0:0" };
        match Host::client(bind.parse().expect("constant")).and_then(|h| ClientNet::new(h, self.cfg.game_stall)) {
            Ok(h) => {
                self.conn = h.with_host(|h| h.connect(addr, Instant::now()));
                self.net = Some(h);
                self.server = Some(addr);
                self.phase = Phase::Connecting;
                self.set_status(format!("connecting to {addr}..."));
            }
            Err(e) => self.fail(&format!("no socket: {e}")),
        }
    }

    fn connect_with(&mut self, addr: SocketAddr) {
        let Some(net) = &self.net else { return };
        self.conn = net.with_host(|h| {
            for _ in 0..5 {
                h.send_punch(addr);
            }
            h.connect(addr, Instant::now())
        });
        self.server = Some(addr);
        self.phase = Phase::Connecting;
        self.set_status(format!("connecting to {addr}..."));
    }

    fn fail(&mut self, why: &str) {
        self.set_status(why.to_string());
        self.phase = Phase::Failed(why.to_string());
        let now = self.now_ms();
        self.ui.add_chat("vimp", &format!("{}: back to story mode", hide_addresses(why)), 0xFF8080, now);
        self.ui.set_online(false);
    }

    /// In a session (looking up, connecting, downloading or playing).
    pub fn in_session(&self) -> bool {
        !matches!(self.phase, Phase::Idle | Phase::Failed(_))
    }

    /// The player leaves: back to story mode (the embedder stops hosting, see `left_session`).
    pub fn leave(&mut self) {
        self.disconnect("left");
        self.left_session = true;
        let now = self.now_ms();
        self.ui.add_chat("vimp", "left the session: story mode (online play starts from the vimp launcher)", 0x9FD8FF, now);
    }

    /// The local player going for a seat where another player's copy sits would pull the copy out,
    /// and the copy is seated again a second later: a tug of war that throws both about. Four
    /// times a second, while getting in: if the seat the game says the player goes for has a copy
    /// in it, the getting-in is stopped and the player is put straight into a free passenger seat
    /// of that car (SET_PED_INTO_VEHICLE; seat 0 up, never the driver's), or only stopped when
    /// none is free. Once an entry: a get-in task sent to the free seat (the first version) left
    /// the game still answering the copy's seat, 23 times in a row, and the driver was pulled out
    /// in the end (host log, 2026-12-09); seating needs no task that could jack.
    fn jack_guard(&mut self, now_ms: u64) {
        if now_ms < self.next_jack_check_ms {
            return;
        }
        self.next_jack_check_ms = now_ms + 250;
        let Some(local) = self.world.borrow().local else { return };
        if local.vehicle.is_some() {
            self.jack_entry = None;
            return;
        }
        let copies: HashSet<GameRef> = self
            .remotes
            .values()
            .filter_map(|r| match r.ped {
                Slot::Live { entity, .. } => Some(entity),
                _ => None,
            })
            .collect();
        if copies.is_empty() {
            self.jack_entry = None;
            return;
        }
        let mut g = self.game.borrow_mut();
        let Some((vehicle, seat)) = g.entering(local.ped) else {
            drop(g);
            self.jack_entry = None;
            return;
        };
        if !g.seat_occupant(vehicle, seat).is_some_and(|p| copies.contains(&p)) {
            return;
        }
        match self.jack_entry {
            // Seated already this entry: a late answer from the game, left alone.
            Some((v, true)) if v == vehicle => return,
            // No free seat this entry: kept from pulling the copy out, said once.
            Some((v, false)) if v == vehicle => {
                g.stop_tasks(local.ped);
                return;
            }
            _ => {}
        }
        g.stop_tasks(local.ped);
        let free = g.free_seat(vehicle).filter(|s| *s >= 0);
        if let Some(s) = free {
            g.seat_ped(local.ped, Some(vehicle), s);
        }
        drop(g);
        self.jack_entry = Some((vehicle, free.is_some()));
        let to = free.map_or("no free seat: stopped".to_string(), |s| format!("seated in seat {s}"));
        self.log(&format!("vimp: the seat you went for ({seat}) has another player in it: {to} (jack guard)"));
    }

    /// A goodbye the embedder keeps for when the game's process ends with no frame to come (see
    /// [`vimp_net::Host::parting`]): the server then lets the others know at once instead of after
    /// its timeout. `None` unless connected.
    pub fn parting(&self) -> Option<vimp_net::Parting> {
        self.net.as_ref()?.with_host(|h| h.parting(self.conn, "game closed"))
    }

    /// Leaves the server: scripts stop, replicas go.
    pub fn disconnect(&mut self, reason: &str) {
        if let Some(net) = self.net.take() {
            net.with_host(|h| {
                if h.is_connected(self.conn) {
                    h.send(self.conn, Channel::Reliable, &ClientMsg::Bye.encode());
                    h.flush(Instant::now());
                    h.disconnect(self.conn, reason);
                }
            });
        }
        self.teardown();
        if self.phase != Phase::Idle {
            self.set_status(format!("disconnected ({reason})"));
            if !matches!(reason, "left" | "joining another server" | "hosting" | "stopped hosting") && !matches!(self.phase, Phase::Failed(_)) {
                let now = self.now_ms();
                self.ui.add_chat("vimp", &format!("disconnected ({}): story mode", hide_addresses(reason)), 0xFF8080, now);
            }
        }
        self.phase = Phase::Idle;
        self.ui.set_online(false);
    }

    fn teardown(&mut self) {
        if self.landing.take().is_some() {
            // Never left held in story mode by a teleport still waiting for the ground.
            self.game.borrow_mut().hold_local(false);
        }
        if self.phase == Phase::Ready {
            self.scripts.stop_all(&self.world);
        }
        let mut doomed = Vec::new();
        for r in self.remotes.values() {
            if let Slot::Live { entity, ours: true, .. } = r.ped {
                doomed.push(entity);
            }
        }
        let mut released = Vec::new();
        for e in self.ents.values() {
            match e.slot {
                Slot::Live { entity, ours: true, .. } => doomed.push(entity),
                Slot::Live { entity, .. } if e.adopted => released.push(entity),
                _ => {}
            }
        }
        {
            let mut g = self.game.borrow_mut();
            for d in &doomed {
                g.delete(*d);
            }
            // Cars of this game that stood for others' stay, damageable again.
            for r in &released {
                g.guard_replica(*r, false);
            }
        }
        self.remotes.clear();
        self.ents.clear();
        self.pending_creates.clear();
        self.external.clear();
        self.shared.clear();
        self.downloads.clear();
        self.stopped_downloads.clear();
        self.download_progress = None;
        self.role = Role::Solo;
        {
            let mut g = self.game.borrow_mut();
            self.sync.reset(&mut *g);
            // Police: a maximum wanted level held at 0 for a host's chase is given back.
            if let Some(police::Cap::Restore(l)) = self.watcher.want(false, 0) {
                g.set_max_wanted(l);
            }
        }
        self.police_armed.clear();
        self.police_copies.clear();
        self.dispatch = police::Dispatch::default();
        self.outfit_reads = population::OutfitReads::default();
        self.npc_outfits.clear();
        self.looks.reset();
        self.loadouts.reset();
        self.coop_reset();
        self.pop_known.clear();
        self.pop_pending.clear();
        self.pop_live.clear();
        let mut w = self.world.borrow_mut();
        let log = std::mem::take(&mut w.log);
        *w = ClientWorld { log, ..Default::default() };
    }

    fn send(&mut self, ch: Channel, m: &ClientMsg) {
        if let Some(net) = &self.net {
            let data = m.encode();
            net.with_host(|h| h.send(self.conn, ch, &data));
        }
    }

    /// A key change from the game.
    pub fn key(&mut self, vk: u32, down: bool, shift: bool) -> Option<UiAction> {
        if self.cfg.point_key != 0 && vk == self.cfg.point_key {
            // Held only when pressed while no menu, chat or page takes the keyboard (typing a B
            // in chat is not a point); let go, it stops.
            self.point_down = down && (self.point_down || !(self.ui.wants_input() || self.scripts.wants_focus()));
        }
        if self.scripts.wants_focus() && self.scripts.key(&self.world, vk, down, shift) {
            return None;
        }
        if self.cfg.capture_key != 0 && vk == self.cfg.capture_key && down && !self.ui.wants_input() {
            let now = self.now_ms();
            let line = match self.capture() {
                Ok(name) => format!("capture saved: {name} (in the logs folder; Send-Logs takes it along)"),
                Err(e) => format!("capture not saved: {e}"),
            };
            self.ui.add_chat("vimp", &line, 0x9FD8FF, now);
            return None;
        }
        self.ui.set_online(self.in_session());
        let action = self.ui.key(vk, down, shift)?;
        match &action {
            UiAction::Disconnect => self.leave(),
            UiAction::Chat(text) => self.chat(text),
            UiAction::Command(cmd) => {
                let line = format!("/vimp {cmd}");
                self.chat(&line);
            }
            UiAction::Offline => {
                let now = self.now_ms();
                self.ui.add_chat("vimp", "story mode: online play starts from the vimp launcher (Connect or Host a server)", 0x9FD8FF, now);
            }
        }
        Some(action)
    }

    /// What the user typed in chat: `/command` (client commands first) or a message.
    pub fn chat(&mut self, text: &str) {
        if self.phase != Phase::Ready {
            let now = self.now_ms();
            self.ui.add_chat("vimp", "not connected yet", 0xFF8080, now);
            return;
        }
        if let Some(cmd) = text.strip_prefix('/') {
            // `/vimp <command>` is always vimp's own; otherwise a client resource's command of
            // that name goes first, then vimp's, then the server's.
            if let Some(own) = cmd.strip_prefix("vimp ") {
                if !self.builtin(own) {
                    let now = self.now_ms();
                    self.ui.add_chat("vimp", "vimp commands: board, tp, summon, accept, deny, q, skip, menu, disconnect", 0x9FD8FF, now);
                }
                return;
            }
            if self.scripts.command(&self.world, cmd) || self.builtin(cmd) {
                return;
            }
            self.send(Channel::Reliable, &ClientMsg::Command { line: cmd.to_string() });
        } else {
            self.send(Channel::Reliable, &ClientMsg::Chat { text: text.to_string() });
        }
    }

    /// vimp's own commands (the co-op menu runs them as `/vimp <command>`); false: not one of them.
    /// A server resource with a command of the same name is reached as `/<name>` only when vimp
    /// does not have it, so vimp's are kept few: board, tp, summon, accept, deny, q, skip.
    fn builtin(&mut self, line: &str) -> bool {
        let mut words = line.split_whitespace();
        let Some(cmd) = words.next() else { return false };
        let reply = match cmd.to_ascii_lowercase().as_str() {
            "board" => self.board(),
            "tp" => self.teleport_to(words.next()),
            "summon" => self.summon(words.next()),
            "accept" => self.answer_summon(words.next(), true),
            "deny" => self.answer_summon(words.next(), false),
            "q" => self.quick_chat(words.next()),
            "skip" => self.skip_vote(),
            "menu" => {
                self.ui.open_menu();
                return true;
            }
            "disconnect" | "leave" => {
                self.leave();
                return true;
            }
            _ => return false,
        };
        let now = self.now_ms();
        self.ui.add_chat("vimp", &reply, 0x9FD8FF, now);
        true
    }

    /// Gets the local player into a free seat of the nearest car another player sits in (its copy
    /// or the twin standing for it here) within [`BOARD_RANGE_M`], by the game's own get-in task
    /// (put in the seat if the game cannot task it).
    fn board(&mut self) -> String {
        let Some(local) = self.world.borrow().local else { return "not in the game yet".into() };
        if local.vehicle.is_some() {
            return "you are in a vehicle already".into();
        }
        let mut g = self.game.borrow_mut();
        let w = self.world.borrow();
        let mut best: Option<(f32, GameRef, String)> = None;
        for (id, r) in &self.remotes {
            let Some((net, _)) = r.seated else { continue };
            let Some(v) = w.entities.get(&net).and_then(|e| e.game) else { continue };
            let Some(p) = g.entity_pos(v) else { continue };
            let d = dist(p, local.state.pos);
            let name = w.players.get(id).map_or_else(|| format!("player {id}"), |p| p.name.clone());
            if d <= BOARD_RANGE_M && best.as_ref().is_none_or(|b| d < b.0) {
                best = Some((d, v, name));
            }
        }
        let Some((_, v, name)) = best else { return format!("no friend's car within {BOARD_RANGE_M} m") };
        let Some(seat) = g.free_seat(v) else { return format!("{name}'s car has no free seat") };
        if !g.ped_enter(local.ped, v, seat) {
            g.seat_ped(local.ped, Some(v), seat);
        }
        drop(w);
        drop(g);
        self.log(&format!("vimp: getting in {name}'s car, seat {seat}"));
        format!("getting in {name}'s car (seat {seat})")
    }

    // ---- co-op (see `crate::coop`)

    fn coop_send(&mut self, to: u16, msg: CoopMsg) {
        self.send(Channel::Reliable, &ClientMsg::Coop { to, msg });
    }

    fn player_name(&self, id: u16) -> String {
        self.world.borrow().players.get(&id).map_or_else(|| format!("player {id}"), |p| p.name.clone())
    }

    /// Another player by id or name (whole, then a part, case ignored); none given: the nearest.
    /// Their id, name and position.
    fn find_player(&self, arg: Option<&str>) -> Option<(u16, String, [f32; 3])> {
        let w = self.world.borrow();
        let me = w.me;
        let here = w.local.map(|l| l.state.pos).unwrap_or_default();
        let mut c: Vec<(u16, String, [f32; 3])> =
            w.players.iter().filter(|(id, _)| **id != me).filter_map(|(id, p)| p.state.map(|s| (*id, p.name.clone(), s.pos))).collect();
        match arg {
            Some(a) => {
                let l = a.to_lowercase();
                let exact = c.iter().position(|(id, n, _)| id.to_string() == a || n.to_lowercase() == l);
                let i = exact.or_else(|| c.iter().position(|(_, n, _)| n.to_lowercase().contains(&l)))?;
                Some(c.swap_remove(i))
            }
            None => {
                c.sort_by(|x, y| dist(x.2, here).total_cmp(&dist(y.2, here)));
                c.into_iter().next()
            }
        }
    }

    /// A new session: blips taken off the map, everything forgotten.
    fn coop_reset(&mut self) {
        let mut g = self.game.borrow_mut();
        for (_, (_, blip)) in std::mem::take(&mut self.coop.blips) {
            g.remove_blip(blip);
        }
        if let Some(b) = self.coop.objective_blip.take() {
            g.remove_blip(b);
        }
        drop(g);
        self.coop = CoopState::default();
        self.ui.compass.clear();
    }

    /// Each tick while playing: our wanted level, mission and cutscene read and sent; the
    /// compass, the blips and the objective kept up; props looked for.
    fn coop_tick(&mut self, now_ms: u64) {
        let cfg = self.cfg.coop;
        let me = self.world.borrow().me;
        if now_ms >= self.coop.next_read_ms {
            self.coop.next_read_ms = now_ms + co::READ_MS;
            let (wanted, mission, cutscene) = {
                let mut g = self.game.borrow_mut();
                let w = g.wanted_level();
                if cfg.story { (w, g.mission_status(), g.cutscene()) } else { (w, None, None) }
            };
            if let Some(level) = wanted.map(|l| l.min(vimp_proto::coop::MAX_WANTED))
                && let Some(m) = co::wanted_change(self.coop.my_wanted, level)
            {
                self.coop.my_wanted = Some(level);
                self.coop.wanted.insert(me, level);
                self.coop_send(SERVER_ID, m);
            }
            if cfg.story {
                if let Some(st) = mission
                    && (self.coop.my_mission != Some(st) || now_ms >= self.coop.mission_sent_ms + co::MISSION_AGAIN_MS)
                {
                    self.coop.my_mission = Some(st);
                    self.coop.mission_sent_ms = now_ms;
                    self.coop_send(SERVER_ID, CoopMsg::Mission { mission: st.0, stage: st.1, objective: st.2 });
                }
                if cutscene != self.coop.cutscene {
                    self.coop.cutscene = cutscene;
                    self.coop.skipped = false;
                    if cutscene.is_some() {
                        let now = self.now_ms();
                        self.ui.add_chat("vimp", "cutscene: /skip (F7 > Co-op) votes to skip it", 0x9FD8FF, now);
                    } else {
                        self.coop.votes.clear();
                    }
                }
                let players = self.world.borrow().players.len();
                if self.coop.cutscene.is_some() && !self.coop.skipped && self.coop.vote_passes(players) {
                    self.coop.skipped = true;
                    self.game.borrow_mut().skip_cutscene();
                    self.log("vimp: cutscene skipped (the vote passed)");
                }
            }
        }
        if cfg.story {
            let want = self.coop.missions.iter().find_map(|(id, m)| m.2.map(|p| (*id, p)));
            if want != self.coop.objective_shown {
                let mut g = self.game.borrow_mut();
                if let Some(b) = self.coop.objective_blip.take() {
                    g.remove_blip(b);
                }
                self.coop.objective_blip = want.and_then(|(_, p)| g.blip_coords(p));
                self.coop.objective_shown = want;
            }
        }
        if cfg.friend_blips {
            let peds = self.remote_peds();
            let mut g = self.game.borrow_mut();
            for (id, ped) in &peds {
                if self.coop.blips.get(id).is_some_and(|b| b.0 == *ped) {
                    continue;
                }
                if let Some((_, old)) = self.coop.blips.remove(id) {
                    g.remove_blip(old);
                }
                if let Some(b) = g.blip_entity(*ped) {
                    self.coop.blips.insert(*id, (*ped, b));
                }
            }
            let gone: Vec<u16> = self.coop.blips.keys().filter(|id| !peds.iter().any(|p| p.0 == **id)).copied().collect();
            for id in gone {
                if let Some((_, b)) = self.coop.blips.remove(&id) {
                    g.remove_blip(b);
                }
            }
        }
        if cfg.compass && now_ms >= self.coop.next_compass_ms {
            self.coop.next_compass_ms = now_ms + 500;
            let w = self.world.borrow();
            let here = w.local.map(|l| l.state.pos);
            let mut rows: Vec<String> = match here {
                Some(here) => w
                    .players
                    .iter()
                    .filter(|(id, _)| **id != me)
                    .filter_map(|(id, p)| p.state.map(|s| co::compass_row(&p.name, here, s.pos, self.coop.wanted.get(id).copied().unwrap_or(0))))
                    .take(4)
                    .collect(),
                None => Vec::new(),
            };
            // Whose game runs the shared peds and traffic here (ReVIved-MP's "whose area" bar).
            let area = match &self.role {
                Role::Follower(h) => w.players.get(h).map(|p| format!("shared world: {}'s", p.name)),
                Role::Host(f) if !f.is_empty() => Some("shared world: yours".to_string()),
                _ => None,
            };
            rows.splice(0..0, area);
            drop(w);
            self.ui.compass = rows;
        }
        if cfg.share_props {
            self.props_tick(now_ms);
        }
    }

    /// `share_props`: the game's objects listed every few seconds and checked a few a tick; a
    /// prop of ours near us that is not networked yet is announced as an entity we own.
    fn props_tick(&mut self, now_ms: u64) {
        let Some(local) = self.world.borrow().local else { return };
        if self.coop.prop_queue.is_empty() {
            if now_ms >= self.coop.next_prop_list_ms {
                self.coop.next_prop_list_ms = now_ms + co::PROP_LIST_MS;
                self.coop.prop_queue = self.game.borrow_mut().list_entities(EntityKind::Object).unwrap_or_default();
            }
            return;
        }
        let n = self.coop.prop_queue.len().min(co::PROP_CHECKS_PER_TICK);
        let batch: Vec<GameRef> = self.coop.prop_queue.drain(..n).collect();
        for e in batch {
            let known = self.world.borrow().net_id_of(e).is_some()
                || self.pending_creates.values().any(|r| *r == e)
                || self.shared.contains(&e)
                || self.external.iter().any(|x| x.0 == e);
            if known || !self.game.borrow_mut().is_own_prop_near(e, local.state.pos, co::PROP_RANGE_M) {
                continue;
            }
            self.external.push((e, EntityKind::Object));
            self.coop.props_shared += 1;
            if self.coop.props_shared <= 3 {
                self.log(&format!("vimp: sharing a prop you have ({} so far)", self.coop.props_shared));
            }
        }
    }

    fn coop_in(&mut self, from: u16, msg: CoopMsg, now_ms: u64) {
        let name = self.player_name(from);
        let cfg = self.cfg.coop;
        match msg {
            CoopMsg::Wanted { level } => {
                let old = self.coop.wanted.insert(from, level).unwrap_or(0);
                let mine = self.coop.my_wanted.unwrap_or(0);
                if level > 0 && old == 0 {
                    self.ui.add_chat("vimp", &format!("{name} is wanted ({level} stars)"), 0xFFB060, now_ms);
                }
                if cfg.shared_wanted && co::escape_together(old, level, mine) {
                    self.game.borrow_mut().clear_wanted();
                    self.ui.add_chat("vimp", &format!("{name} lost the police: so did you"), 0x9FE09F, now_ms);
                    self.log(&format!("vimp: {name} lost the police; your wanted level ({mine}) cleared too"));
                }
            }
            CoopMsg::QuickChat { line } => {
                if let Some(text) = QUICK_CHAT.get(usize::from(line)) {
                    self.ui.add_chat(&name, text, 0xFFE08A, now_ms);
                }
            }
            CoopMsg::SummonAsk { pos } => {
                self.coop.summons.retain(|s| s.0 != from);
                self.coop.summons.push((from, pos, now_ms));
                self.ui.add_chat("vimp", &format!("{name} wants to bring you to them: /accept or /deny (F7 > Co-op), 30 s"), 0x9FD8FF, now_ms);
            }
            CoopMsg::SummonAnswer { accept } => {
                let text = if accept { format!("{name} accepted: on the way") } else { format!("{name} declined") };
                self.ui.add_chat("vimp", &text, 0x9FD8FF, now_ms);
            }
            CoopMsg::Mission { mission, stage, objective } => {
                if !cfg.story {
                    return;
                }
                let old = self.coop.missions.insert(from, (mission, stage, objective));
                if old.map(|o| (o.0, o.1)) != Some((mission, stage)) {
                    let text = if mission == 0 { format!("{name} is not on a mission") } else { format!("{name}: mission {mission:08x}, stage {stage}") };
                    self.ui.add_chat("vimp", &text, 0x9FD8FF, now_ms);
                }
            }
            CoopMsg::SkipVote { yes, .. } => {
                if cfg.story {
                    self.coop.votes.insert(from, yes);
                    if yes {
                        self.ui.add_chat("vimp", &format!("{name} votes to skip the cutscene"), 0xA0A0A0, now_ms);
                    }
                }
            }
        }
    }

    /// `/tp [player]`: next to them (the nearest other player when none is named).
    /// `/tp` and `/summon` move the local player; a long way (more than [`LONG_TELEPORT_M`]) and it is held there until
    /// the game has loaded the ground around it, so it does not fall through the unloaded world
    /// (at most [`LANDING_MS`], then let go anyway).
    fn teleport(&mut self, pos: [f32; 3], heading: f32) {
        let from = self.world.borrow().local.map(|l| l.state.pos);
        let mut g = self.game.borrow_mut();
        g.teleport_local(pos, heading);
        if from.is_none_or(|f| dist(f, pos) > LONG_TELEPORT_M) {
            g.hold_local(true);
            drop(g);
            self.landing = Some(self.now_ms());
        }
    }

    /// See [`Client::teleport`]: lets go once the ground is there.
    fn land(&mut self, now_ms: u64) {
        let Some(since) = self.landing else { return };
        let loaded = self.game.borrow_mut().ground_loaded();
        if loaded || now_ms >= since + LANDING_MS {
            self.game.borrow_mut().hold_local(false);
            self.landing = None;
            let took = now_ms.saturating_sub(since) as f32 / 1000.0;
            self.log(&format!("vimp: teleport landed after {took:.1} s{}", if loaded { "" } else { " (the ground did not load: let go)" }));
        }
    }

    fn teleport_to(&mut self, who: Option<&str>) -> String {
        let Some((_, name, pos)) = self.find_player(who) else { return "no such player here".into() };
        self.teleport(co::beside(pos), f32::NAN);
        self.log(&format!("vimp: teleported to {name}"));
        format!("teleported to {name}")
    }

    /// `/summon [player]`: asks them to come here; they come only if they `/accept`.
    fn summon(&mut self, who: Option<&str>) -> String {
        let Some((id, name, _)) = self.find_player(who) else { return "no such player here".into() };
        let Some(here) = self.world.borrow().local.map(|l| l.state.pos) else { return "not in the game yet".into() };
        self.coop_send(id, CoopMsg::SummonAsk { pos: here });
        format!("asked {name} to come to you")
    }

    /// `/accept [player]` / `/deny [player]`: answers a summon (the newest when none is named).
    fn answer_summon(&mut self, who: Option<&str>, accept: bool) -> String {
        let now = self.now_ms();
        let from = who.and_then(|w| self.find_player(Some(w))).map(|p| p.0);
        let Some((id, pos)) = self.coop.take_summon(from, now) else { return "nobody is asking you over".into() };
        let name = self.player_name(id);
        self.coop_send(id, CoopMsg::SummonAnswer { accept });
        if !accept {
            return format!("declined {name}");
        }
        self.teleport(co::beside(pos), f32::NAN);
        self.log(&format!("vimp: went to {name} (summoned)"));
        format!("went to {name}")
    }

    /// `/q <1-8>`: a quick-chat line to everyone.
    fn quick_chat(&mut self, n: Option<&str>) -> String {
        let Some(i) = n.and_then(|n| n.parse::<usize>().ok()).filter(|i| (1..=QUICK_CHAT.len()).contains(i)) else {
            let list: Vec<String> = QUICK_CHAT.iter().enumerate().map(|(i, t)| format!("{} {t}", i + 1)).collect();
            return format!("/q <n>: {}", list.join(", "));
        };
        self.coop_send(SERVER_ID, CoopMsg::QuickChat { line: (i - 1) as u8 });
        let (me, now) = (self.world.borrow().me, self.now_ms());
        let name = self.player_name(me);
        self.ui.add_chat(&name, QUICK_CHAT[i - 1], 0xFFE08A, now);
        "sent".into()
    }

    /// `/skip`: a vote to skip the cutscene (story co-op).
    fn skip_vote(&mut self) -> String {
        if !self.cfg.coop.story {
            return "story co-op is off (story_coop = 1 in vimp.ini)".into();
        }
        let me = self.world.borrow().me;
        self.coop.votes.insert(me, true);
        self.coop_send(SERVER_ID, CoopMsg::SkipVote { cutscene: self.coop.cutscene.unwrap_or(0), yes: true });
        let players = self.world.borrow().players.len();
        let yes = self.coop.votes.values().filter(|v| **v).count();
        format!("voted to skip ({yes} of {players})")
    }

    /// One client frame (call once per game tick).
    pub fn tick(&mut self) {
        self.ui.set_online(self.in_session());
        let started = self.tick_times.start();
        let now_ms = self.now_ms();
        self.world.borrow_mut().now_ms = now_ms;
        self.pump(now_ms);
        let mut t = self.tick_times.part("receive", started);
        if self.phase == Phase::Ready {
            self.local(now_ms);
            self.coop_tick(now_ms);
            t = self.tick_times.part("local", t);
            self.world_sync(now_ms);
            self.externals();
            t = self.tick_times.part("world", t);
            self.scripts.tick(&self.world, now_ms);
            self.requests();
            t = self.tick_times.part("scripts", t);
            self.remote_players(now_ms);
            self.jack_guard(now_ms);
            self.land(now_ms);
            t = self.tick_times.part("players", t);
            self.net_entities(now_ms);
            t = self.tick_times.part("entities", t);
            self.population(now_ms);
            self.police(now_ms);
            self.outfits(now_ms);
            t = self.tick_times.part("population", t);
            self.net_report(now_ms);
            let out = std::mem::take(&mut self.world.borrow_mut().out);
            for m in out {
                let ch = match m {
                    ClientMsg::EntityStates(_) => Channel::Unreliable,
                    _ => Channel::Reliable,
                };
                self.send(ch, &m);
            }
            t = self.tick_times.part("send", t);
        }
        let _ = t;
        self.point_tick();
        let chat = std::mem::take(&mut self.world.borrow_mut().chat);
        for (a, t, rgb) in chat {
            self.ui.add_chat(&a, &t, rgb, now_ms);
        }
        let log = std::mem::take(&mut self.world.borrow_mut().log);
        for l in log {
            self.log(&l);
        }
        let t = Instant::now();
        self.draw(now_ms);
        self.tick_times.part("draw", t);
        self.tick_times.end(started);
    }

    fn pump(&mut self, now_ms: u64) {
        let Some(net) = &self.net else { return };
        let events: Vec<_> = net.with_host(|h| std::iter::from_fn(|| h.poll()).collect());
        let mut msgs = Vec::new();
        let mut dropped = None;
        let mut connected = false;
        let mut oob = Vec::new();
        for event in events {
            match event {
                Event::Connected(..) => connected = true,
                Event::Disconnected(_, r) => dropped = Some(r),
                Event::Message(_, _, data) => msgs.push(data),
                Event::Oob(from, data) => oob.push((from, data)),
            }
        }
        for (from, data) in oob {
            self.on_oob(from, &data);
        }
        if let Phase::LookingUp { code, since_ms } = &self.phase
            && now_ms.saturating_sub(*since_ms) > 8000
        {
            let c = code.clone();
            self.net = None;
            self.fail(&format!("room {c}: no answer from the rendezvous service"));
            return;
        }
        if connected {
            let hello = ClientMsg::Hello {
                proto: PROTOCOL_VERSION,
                name: self.cfg.name.clone(),
                build: "b99f876b74d4a77f".into(),
                password: self.cfg.password.clone(),
            };
            self.send(Channel::Reliable, &hello);
            self.set_status("connected; joining...");
        }
        for data in msgs {
            match ServerMsg::decode(&data) {
                Ok(m) => self.on_message(m, now_ms),
                Err(e) => self.log(&format!("vimp: bad message from the server: {e}")),
            }
            if self.net.is_none() {
                return;
            }
        }
        if let Some(r) = dropped {
            self.net = None;
            self.teardown();
            self.fail(&format!("connection lost: {r}"));
        } else if self.download_progress.is_some_and(|last| last.elapsed() > DOWNLOAD_TIMEOUT) {
            self.disconnect("download stalled");
            self.fail("resource download stalled (no progress for 60 seconds)");
        }
    }

    fn on_oob(&mut self, _from: SocketAddr, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let Phase::LookingUp { code, .. } = &self.phase else { return };
        let code = code.clone();
        match vimp_net::punch::parse_reply(&text) {
            Some(vimp_net::punch::RvReply::Found { host, .. }) => {
                self.connect_with(host);
            }
            Some(vimp_net::punch::RvReply::Unknown { .. }) => {
                self.net = None;
                self.fail(&format!("room {code} not found"));
            }
            _ => {}
        }
    }

    fn on_message(&mut self, m: ServerMsg, now_ms: u64) {
        match m {
            ServerMsg::Welcome { proto, player_id, server_name, resources, manifest, .. } => {
                if proto != PROTOCOL_VERSION {
                    self.disconnect("protocol mismatch");
                    return;
                }
                {
                    let mut w = self.world.borrow_mut();
                    w.me = player_id;
                    w.server_name = server_name.clone();
                    w.players.insert(player_id, PlayerInfo { name: self.cfg.name.clone(), ..Default::default() });
                }
                self.resources = resources;
                self.manifest = manifest;
                self.phase = Phase::Downloading;
                self.download_progress = Some(Instant::now());
                if let Some(net) = &self.net {
                    net.with_host(|h| h.set_timeout(Some(DOWNLOAD_TIMEOUT)));
                }
                self.set_status(format!("joining {server_name} as player {player_id}: resources..."));
                self.start_downloads();
            }
            ServerMsg::Reject { reason } | ServerMsg::Kick { reason } => {
                self.net = None;
                self.teardown();
                self.fail(&format!("refused: {reason}"));
                let now = self.now_ms();
                self.ui.add_chat("vimp", &format!("refused: {reason}"), 0xFF8080, now);
            }
            ServerMsg::FileChunk { resource, path, offset, total, data } => self.on_chunk(&resource, &path, offset, total, data),
            ServerMsg::Ready => {
                if self.prefetch.is_some() {
                    self.disconnect("unexpected join during resource download");
                    self.fail("the server started the session before its resources were cached");
                    return;
                }
                self.phase = Phase::Ready;
                self.download_progress = None;
                if let Some(net) = &self.net {
                    net.with_host(|h| h.set_timeout(None));
                }
                let name = self.world.borrow().server_name.clone();
                self.set_status(format!("playing on {name}"));
                let loaded = self.loaded_resources();
                self.downloads.clear();
                // 0: not sharing (the server leaves us out of population sync); else at least 1.
                let priority = if self.cfg.population.enabled { self.cfg.population.priority.max(1) } else { 0 };
                self.send(Channel::Reliable, &ClientMsg::Prefs { population_priority: priority, world_sync: self.cfg.world.enabled });
                self.scripts.start(&self.world, loaded);
            }
            ServerMsg::PlayerJoined { id, name } => {
                self.world.borrow_mut().players.insert(id, PlayerInfo { name: name.clone(), ..Default::default() });
                let buf = self.new_buf();
                self.remotes.insert(id, Remote::new(buf));
                if self.phase == Phase::Ready {
                    self.ui.add_chat("vimp", &format!("{name} joined"), 0xA0E0A0, now_ms);
                }
                self.scripts.local_event(&self.world, "vimp:playerJoined", vec![Value::Int(i64::from(id)), Value::str(name)]);
            }
            ServerMsg::PlayerLeft { id, reason } => {
                let name = self.world.borrow_mut().players.remove(&id).map(|p| p.name).unwrap_or_default();
                if let Some(r) = self.remotes.remove(&id)
                    && let Slot::Live { entity, ours: true, .. } = r.ped
                {
                    self.game.borrow_mut().delete(entity);
                    self.world.borrow_mut().handles.forget(entity);
                }
                self.world.borrow_mut().bags.remove(&BagId::Player(id));
                self.coop.forget(id);
                if let Some((_, blip)) = self.coop.blips.remove(&id) {
                    self.game.borrow_mut().remove_blip(blip);
                }
                self.ui.add_chat("vimp", &format!("{name} left ({reason})"), 0xA0A0A0, now_ms);
                self.scripts.local_event(&self.world, "vimp:playerLeft", vec![Value::Int(i64::from(id)), Value::str(reason)]);
            }
            ServerMsg::Snapshot { players, .. } => {
                let mut w = self.world.borrow_mut();
                for (id, s) in players {
                    if id != w.me {
                        self.net_stats.players.entry(id).or_default().arrived(s.time_ms, now_ms);
                    }
                    if let Some(r) = self.remotes.get_mut(&id) {
                        r.buf.push(s, now_ms);
                    }
                    if let Some(p) = w.players.get_mut(&id) {
                        p.state = Some(s);
                    }
                }
            }
            // The server's own requests (SetEntityCoords on a player's ped, ...).
            ServerMsg::Event { name, payload, .. } if name == "__vimp:teleport" => {
                if let Ok(Value::Array(a)) = Value::from_msgpack(&payload) {
                    let f = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    let heading = a.get(3).and_then(Value::as_f64).map_or(f32::NAN, |h| h as f32);
                    self.world.borrow_mut().requests.push(ScriptRequest::Teleport { pos: [f(0), f(1), f(2)], heading });
                }
            }
            ServerMsg::Event { name, payload, source } => self.scripts.net_event(&self.world, &name, &payload, source),
            ServerMsg::StateBag { bag, key, value } => {
                if let Ok(v) = Value::from_msgpack(&value) {
                    self.world.borrow_mut().bag_received(bag, &key, v);
                }
            }
            ServerMsg::EntityCreated { net_id, owner, kind, model, pos, heading, local_id } => {
                let me = self.world.borrow().me;
                let mut slot = Slot::None;
                if local_id != 0 && owner == me
                    && let Some(r) = self.pending_creates.remove(&local_id)
                {
                    // Ours already: the entity the request was for (a script's spawn is ours to delete).
                    slot = Slot::Live { entity: r, model, ours: false };
                    if self.pop_pending.remove(&r) {
                        self.pop_live.insert(net_id, r);
                    }
                }
                self.ents.insert(
                    net_id,
                    NetEnt {
                        kind,
                        model,
                        owner,
                        slot: slot.clone(),
                        buf: self.new_buf(),
                        spawn_pos: pos,
                        heading,
                        placed: false,
                        off_since: None,
                        health: HealthTrack::default(),
                        foot: Foot::default(),
                        seated: None,
                        sends: 0,
                        last_rot: None,
                        ang_vel: [0.0; 3],
                        last_drive_ms: None,
                        engine: false,
                        vehicle: RemoteVehicle::default(),
                        next_detail_ms: 0,
                        guarded: false,
                        resting: false,
                        floating: false,
                        down: false,
                        lin: motion::LinBlend::default(),
                        last_set_vel: None,
                        kept_avg: 1.0,
                        twin_checked: false,
                        adopted: false,
                        next_pop_send_ms: 0,
                        unread_since: None,
                    },
                );
                let game = if let Slot::Live { entity, .. } = slot { Some(entity) } else { None };
                self.world.borrow_mut().entities.insert(net_id, EntityInfo { kind, model, owner, game });
            }
            ServerMsg::EntityDeleted { net_id } => {
                // Our own population entity: the game's, kept.
                let ambient = self.pop_live.remove(&net_id).is_some();
                if ambient {
                    self.ents.remove(&net_id);
                } else if let Some(e) = self.ents.remove(&net_id)
                    && let Slot::Live { entity, .. } = e.slot
                {
                    // Not the vehicle we sit in, even if the server lets it go; not a car of this
                    // game that stood for another's (it is let go, as it was before).
                    let mine = self.world.borrow().local.and_then(|l| l.vehicle).is_some_and(|v| v.entity == entity);
                    if e.adopted {
                        self.game.borrow_mut().guard_replica(entity, false);
                    } else if !mine {
                        self.game.borrow_mut().delete(entity);
                    }
                    self.world.borrow_mut().handles.forget(entity);
                }
                self.world.borrow_mut().entities.remove(&net_id);
                self.world.borrow_mut().bags.remove(&BagId::Entity(net_id));
            }
            ServerMsg::EntityOwner { net_id, owner } => {
                {
                    let w = self.world.borrow();
                    if let Some(e) = w.entities.get(&net_id) {
                        let msg = format!("vimp: {:?} {net_id} (model {:#x}) passes from player {} to player {owner}", e.kind, e.model, e.owner);
                        drop(w);
                        self.log(&msg);
                    }
                }
                if owner != self.world.borrow().me {
                    // Someone else drives our ambient car now: no longer ours to share.
                    self.pop_live.remove(&net_id);
                }
                if let Some(e) = self.ents.get_mut(&net_id) {
                    e.owner = owner;
                    // Fresh samples from the new owner only.
                    e.buf = Buffer::new(self.cfg.interp_delay_ms);
                    e.buf.adaptive = self.cfg.motion.adaptive_delay;
                    // Ours now: its detail goes out at once. Another's: its next is applied whole.
                    e.next_detail_ms = 0;
                    e.vehicle.new_owner();
                    // Its health is looked at afresh: a drop from before (while ours) is not
                    // taken for damage done to the new owner's.
                    e.health = HealthTrack::default();
                    e.unread_since = None;
                }
                if let Some(e) = self.world.borrow_mut().entities.get_mut(&net_id) {
                    e.owner = owner;
                }
            }
            ServerMsg::EntityStates(states) => {
                for (id, s) in states {
                    if s.pos == [0.0; 3] {
                        // A reference gone from its owner's game reads as a dead entity at the
                        // origin; an older owner sends that. Not a state: its copy is neither
                        // killed (a car blown up) nor moved there (and culled) for it.
                        continue;
                    }
                    self.net_stats.entities.entry(id).or_default().arrived(s.time_ms, now_ms);
                    if let Some(e) = self.ents.get_mut(&id) {
                        e.buf.push(s, now_ms);
                    }
                }
            }
            ServerMsg::VehicleDetails(details) => {
                let me = self.world.borrow().me;
                for (id, d) in details {
                    if let Some(e) = self.ents.get_mut(&id)
                        && e.owner != me
                        && e.kind == EntityKind::Vehicle
                    {
                        e.vehicle.set_detail(d);
                    }
                }
            }
            ServerMsg::ChatLine { author, text, rgb } => self.ui.add_chat(&author, &text, rgb, now_ms),
            ServerMsg::Shot { player, from, to, weapon } => self.on_shot(player, from, to, weapon),
            ServerMsg::Damage { attacker, victim, amount, weapon } => self.on_damage(attacker, victim, amount, weapon),
            ServerMsg::EntityCombat(c) => self.on_entity_combat(c),
            ServerMsg::EntityOutfit { entity, outfit } => {
                if self.cfg.population.npc_outfits && self.cfg.appearance.enabled {
                    self.npc_outfits.insert(entity, (outfit, None));
                }
            }
            ServerMsg::Population { host, followers } => {
                let me = self.world.borrow().me;
                let role = Role::from_msg(me, host, followers);
                if !matches!(role, Role::Host(_)) {
                    self.unshare_population();
                }
                if role != self.role {
                    self.log(&format!("vimp: population: {role:?}"));
                }
                self.role = role;
            }
            ServerMsg::Coop { from, msg } => self.coop_in(from, msg, now_ms),
            ServerMsg::Look { player, model, items } => {
                if let Some(r) = self.remotes.get_mut(&player) {
                    r.look.set(model, items);
                }
            }
            ServerMsg::Loadout { player, weapons } => {
                if let Some(r) = self.remotes.get_mut(&player) {
                    r.loadout.set(&weapons);
                }
            }
            ServerMsg::World { source, state, transition, forced } => {
                if source != self.sync.source {
                    let me = self.world.borrow().me;
                    let who = if source == me { "this game".to_string() } else if source == SERVER_ID { "the server".to_string() } else { format!("player {source}") };
                    self.log(&format!("vimp: time and weather from {who}"));
                }
                self.sync.on_message(source, state, transition, forced);
            }
            ServerMsg::ResourceStart(info) => {
                if self.phase == Phase::Ready {
                    // Fetched like at join; started when complete.
                    self.resources.retain(|r| r.name != info.name);
                    self.resources.push(info.clone());
                    self.prepare_files(&info);
                    self.check_downloads();
                }
            }
            ServerMsg::ResourceStop { name } => {
                self.resources.retain(|r| r.name != name);
                self.scripts.resource_stopped(&self.world, &name);
                if self.phase == Phase::Ready {
                    for d in self.downloads.iter().filter(|d| d.resource == name && d.requested && !d.done) {
                        self.stopped_downloads.insert((d.resource.clone(), d.path.clone()));
                    }
                    self.downloads.retain(|d| d.resource != name);
                    self.check_downloads();
                }
            }
        }
    }

    // ---- downloads

    fn cache_path(&self, hash: &[u8; 16]) -> Option<PathBuf> {
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        self.cfg.cache_dir.as_ref().map(|d| d.join(hex))
    }

    fn start_downloads(&mut self) {
        self.downloads.clear();
        let list = self.resources.clone();
        for r in &list {
            self.prepare_files(r);
        }
        self.check_downloads();
    }

    fn prepare_files(&mut self, r: &ResourceInfo) {
        for f in &r.files {
            let cached = self.cache_path(&f.hash).and_then(|p| std::fs::read(p).ok()).filter(|d| d.len() == f.size as usize && file_hash(d) == f.hash);
            let done = cached.is_some();
            let key = (r.name.clone(), f.path.clone());
            let on_its_way = self.downloads.iter().any(|d| d.resource == r.name && d.path == f.path && d.requested && !d.done);
            let superseded = self.stopped_downloads.remove(&key) || on_its_way;
            self.downloads.retain(|d| !(d.resource == r.name && d.path == f.path));
            self.downloads.push(Partial {
                resource: r.name.clone(), path: f.path.clone(), info: f.clone(),
                data: cached.unwrap_or_default(), done, requested: false, superseded: superseded && !done,
            });
        }
    }

    fn request_pending_files(&mut self) {
        let in_flight = self.downloads.iter().filter(|d| d.requested && !d.done).count();
        let Some(net) = &self.net else { return };
        net.with_host(|h| {
            for d in self.downloads.iter_mut().filter(|d| !d.requested && !d.done).take(DOWNLOAD_FILE_WINDOW.saturating_sub(in_flight)) {
                let msg = ClientMsg::RequestFile { resource: d.resource.clone(), path: d.path.clone() };
                d.requested = h.send(self.conn, Channel::Reliable, &msg.encode());
            }
        });
    }

    fn on_chunk(&mut self, resource: &str, path: &str, offset: u32, total: u32, data: Vec<u8>) {
        let Some(i) = self.downloads.iter().position(|d| d.resource == resource && d.path == path && d.requested && !d.done) else { return };
        if total == 0 && data.is_empty() && self.downloads[i].info.size != 0 {
            self.disconnect("download failed");
            self.fail(&format!("the server could not send {resource}/{path}"));
            return;
        }
        let d = &mut self.downloads[i];
        if offset == 0 && total == d.info.size {
            // A transfer starts (again: the server restarts one asked for twice).
            d.data.clear();
        } else if offset as usize != d.data.len() || total != d.info.size {
            if d.superseded {
                return; // the rest of the transfer of an older version
            }
            self.disconnect("download failed");
            self.fail(&format!("{resource}/{path} arrived with an invalid file chunk"));
            return;
        }
        if data.len() > (total as usize).saturating_sub(d.data.len()) {
            self.disconnect("download failed");
            self.fail(&format!("{resource}/{path} arrived with an invalid file chunk"));
            return;
        }
        d.data.extend_from_slice(&data);
        if !data.is_empty() || total == 0 {
            self.download_progress = Some(Instant::now());
        }
        if d.data.len() == total as usize {
            if file_hash(&d.data) != d.info.hash && d.superseded {
                // An older version of the same size, sent for the earlier request: the new one
                // follows (asked for again, see `superseded`).
                d.superseded = false;
                d.data.clear();
                return;
            }
            d.done = true;
            if file_hash(&d.data) != d.info.hash {
                let what = format!("{resource}/{path}");
                self.disconnect("download failed");
                self.fail(&format!("{what} arrived damaged (hash)"));
                return;
            }
            let hash = d.info.hash;
            if let Some(p) = self.cache_path(&hash)
                && let Err(error) = write_cache(&p, &self.downloads[i].data)
                && self.prefetch.is_some()
            {
                self.disconnect("resource cache write failed");
                self.fail(&format!("could not cache {resource}/{path} ({})", error.kind()));
                return;
            }
        }
        self.check_downloads();
    }

    fn check_downloads(&mut self) {
        let progress = ResourceProgress {
            files_done: self.downloads.iter().filter(|d| d.done).count(),
            files_total: self.downloads.len(),
            bytes_done: self.downloads.iter().map(|d| d.data.len() as u64).sum(),
            bytes_total: self.downloads.iter().map(|d| u64::from(d.info.size)).sum(),
        };
        if let Some(prefetch) = &mut self.prefetch {
            prefetch.progress = Some(progress);
        }
        if progress.files_done < progress.files_total {
            self.download_progress.get_or_insert_with(Instant::now);
            self.request_pending_files();
            let percent = (100.0 * progress.fraction()) as u32;
            self.status_line = format!("downloading resources {} / {} ({percent}%)", progress.files_done, progress.files_total);
            return;
        }
        if self.phase == Phase::Downloading {
            // The hash over what we have, as we computed it.
            let infos: Vec<ResourceInfo> = self
                .resources
                .iter()
                .map(|r| ResourceInfo {
                    name: r.name.clone(),
                    files: r
                        .files
                        .iter()
                        .map(|f| {
                            let data = self.downloads.iter().find(|d| d.resource == r.name && d.path == f.path).map(|d| d.data.as_slice()).unwrap_or(&[]);
                            FileInfo { path: f.path.clone(), size: data.len() as u32, hash: file_hash(data) }
                        })
                        .collect(),
                })
                .collect();
            let manifest = manifest_hash(&infos);
            if let Some(prefetch) = &mut self.prefetch {
                if manifest != self.manifest {
                    self.disconnect("resource manifest mismatch");
                    self.fail("the downloaded resources do not match the server's manifest");
                } else {
                    prefetch.complete = true;
                }
                return;
            }
            self.send(Channel::Reliable, &ClientMsg::ResourcesReady { manifest });
            self.download_progress = Some(Instant::now());
            self.set_status("resources ready; entering...");
        } else if self.phase == Phase::Ready {
            self.download_progress = None;
            // A resource (re)started while playing.
            let names: Vec<String> = self.downloads.iter().map(|d| d.resource.clone()).collect();
            let mut started = Vec::new();
            for n in names {
                if started.contains(&n) {
                    continue;
                }
                started.push(n.clone());
                let r = self.loaded(&n);
                self.scripts.resource_started(&self.world, r);
            }
            self.downloads.clear();
            // The status said "downloading resources" until the next change otherwise.
            let name = self.world.borrow().server_name.clone();
            self.set_status(format!("playing on {name}"));
        }
    }

    fn loaded(&self, name: &str) -> LoadedResource {
        LoadedResource {
            name: name.to_string(),
            files: self.downloads.iter().filter(|d| d.resource == name).map(|d| (d.path.clone(), d.data.clone())).collect(),
        }
    }

    fn loaded_resources(&self) -> Vec<LoadedResource> {
        self.resources.iter().map(|r| self.loaded(&r.name)).collect()
    }

    // ---- time and weather

    /// Applies the server's clock and weather, or (the source) reports ours.
    fn world_sync(&mut self, now_ms: u64) {
        let me = self.world.borrow().me;
        let report = {
            let mut g = self.game.borrow_mut();
            self.sync.tick(&mut *g, &self.cfg.world, me, now_ms)
        };
        if let Some(st) = report {
            self.send(Channel::Reliable, &ClientMsg::World(st));
        }
    }

    // ---- the local player

    /// The point key: while it is held on foot (no menu or chat open, alive), the local player
    /// points; `local` sends it. Works in story mode too.
    fn point_tick(&mut self) {
        if !self.point_down && !self.pointing {
            return;
        }
        let blocked = self.ui.wants_input() || self.scripts.wants_focus();
        // Online the state was read this tick; offline it is read only while the key matters.
        let local = if self.phase == Phase::Ready { self.world.borrow().local } else { self.game.borrow_mut().local_player() };
        let mut g = self.game.borrow_mut();
        let want = self.point_down
            && !blocked
            && local.is_some_and(|l| l.vehicle.is_none() && !l.state.has(flags::DEAD) && !l.state.has(flags::RAGDOLL))
            && !g.other_menu_open();
        match local {
            Some(l) if want => {
                // Every frame: the arm follows the camera.
                let at = g.point_target().unwrap_or_else(|| ahead(&l.state));
                g.ped_point(l.ped, Some(at));
                self.point_aim = at;
            }
            Some(l) if self.pointing => g.ped_point(l.ped, None),
            _ => {}
        }
        if self.pointing && !want {
            // Stopped by a menu, a vehicle or a fall: pressed again to point again.
            self.point_down = self.point_down && !blocked;
        }
        self.pointing = want && local.is_some();
    }

    fn local(&mut self, now_ms: u64) {
        let local = self.game.borrow_mut().local_player();
        let me = self.world.borrow().me;
        self.world.borrow_mut().local = local;
        let Some(local) = local else { return };
        if let Some(p) = self.world.borrow_mut().players.get_mut(&me) {
            p.ped = Some(local.ped);
        }
        let look = {
            let mut g = self.game.borrow_mut();
            self.looks.poll(&mut *g, &self.cfg.appearance, local.ped, local.state.model, now_ms)
        };
        if let Some((model, items)) = look {
            self.send(Channel::Reliable, &ClientMsg::Look { model, items });
        }
        let loadout = {
            let mut g = self.game.borrow_mut();
            self.loadouts.poll(&mut *g, &self.cfg.loadout, local.ped, now_ms)
        };
        if let Some(weapons) = loadout {
            self.send(Channel::Reliable, &ClientMsg::Loadout { weapons });
        }
        let mut state = local.state;
        state.flags &= !flags::POINTING;
        state.vehicle = 0;
        let driving = local.vehicle.filter(|v| v.seat == -1).map(|_| (state.pos, state.speed));
        let shot = state.has(flags::SHOOTING).then(|| combat::shot_line(state.pos, state.heading, state.aim));
        self.blame.note(now_ms, &combat::Me { ped: local.ped, pos: state.pos, weapon: state.weapon, vehicle: local.vehicle.map(|v| v.entity), shot, driving });
        if self.cfg.combat.combat {
            self.shots_out(&state, now_ms);
        } else {
            state.weapon = 0;
            state.aim = [0.0; 3];
            state.flags &= !(flags::AIMING | flags::SHOOTING);
        }
        if !self.cfg.motion.stance {
            state.flags &= !(flags::CROUCHING | flags::RAGDOLL);
        }
        // Pointing: where to, in the aim field (copies point there, not where their viewer looks).
        if self.pointing && !state.has(flags::AIMING | flags::SHOOTING) {
            state.flags |= flags::POINTING;
            state.aim = self.point_aim;
        }
        // Jumps from the motion (IS_PED_JUMPING does not read true on this build).
        if self.jump.update(&self.cfg.motion, state.vel, local.vehicle.is_some(), now_ms) {
            if state.flags & flags::JUMPING == 0 && !self.jump_logged {
                self.log(&format!("vimp: your jump is sent (upward {:.1} m/s)", state.vel[2]));
            }
            state.flags |= flags::JUMPING;
        }
        self.jump_logged = state.flags & flags::JUMPING != 0;
        if let Some(v) = local.vehicle {
            let known = self.world.borrow().net_id_of(v.entity);
            match known {
                Some(net) => {
                    // The vehicle we sit in must be sent: its record here live on this very car. A record that
                    // was not (a replica never placed, a slot still spawning, another car's) left the car we
                    // drove unsent for minutes while our state said we drove it: frozen, sliding replicas
                    // for everyone else (2026-12-08, vehicle 696).
                    let me = self.world.borrow().me;
                    if v.seat == -1
                        && let Some(e) = self.ents.get_mut(&net)
                        && !matches!(e.slot, Slot::Live { entity, .. } if entity == v.entity)
                    {
                        let was = format!("{:?}", e.slot);
                        e.slot = Slot::Live { entity: v.entity, model: v.model, ours: false };
                        e.buf = Buffer::new(self.cfg.interp_delay_ms);
                        e.buf.adaptive = self.cfg.motion.adaptive_delay;
                        let owner = e.owner;
                        self.log(&format!("vimp: your vehicle {net} was not live here ({was}, owner {owner}, you {me}): put back on your car so it is sent"));
                    } else if v.seat == -1
                        && let Some(e) = self.ents.get(&net)
                        && e.owner != me
                        && now_ms >= self.next_vehicle_warn_ms
                    {
                        self.next_vehicle_warn_ms = now_ms + 10_000;
                        self.log(&format!("vimp: your vehicle {net} is player {}'s here, not yours: not sent until the server hands it to you", e.owner));
                    } else if v.seat == -1 && !self.ents.contains_key(&net) && now_ms >= self.next_vehicle_warn_ms {
                        self.next_vehicle_warn_ms = now_ms + 10_000;
                        self.log(&format!("vimp: your vehicle {net} has no record here: it is not sent"));
                    }
                    state.vehicle = net;
                    state.seat = v.seat;
                    state.flags |= flags::IN_VEHICLE;
                }
                None if v.seat == -1 && !self.pending_creates.values().any(|r| *r == v.entity) => {
                    // A world vehicle we drive: networked from now on, owned by us.
                    let local_id = {
                        let mut w = self.world.borrow_mut();
                        w.next_local_id = w.next_local_id.wrapping_add(1).max(1);
                        w.next_local_id
                    };
                    self.pending_creates.insert(local_id, v.entity);
                    let pos = local.state.pos;
                    let msg = ClientMsg::EntityCreate { local_id, kind: EntityKind::Vehicle, model: v.model, pos, heading: local.state.heading, population: false };
                    self.send(Channel::Reliable, &msg);
                }
                None => {}
            }
        }
        // A fixed schedule (not "interval since the last send"): at 20 fps with a 20/s rate every
        // frame sends, where frames a little under 50 ms apart used to skip every other one. A
        // game slower than the rate sends every frame.
        let interval = 1000 / u64::from(self.cfg.send_rate.max(1));
        if now_ms < self.last_send_ms {
            return;
        }
        self.last_send_ms = if now_ms - self.last_send_ms > interval { now_ms + interval } else { self.last_send_ms + interval };
        state.time_ms = now_ms as u32;
        self.send(Channel::Sequenced, &ClientMsg::State(state));
        // Entities we own; shared spawns that are gone here (deleted by the plugin that made them)
        // are deleted for everyone.
        let mut states = Vec::new();
        let mut details: Vec<(u32, VehicleDetail)> = Vec::new();
        let vc = self.cfg.vehicles;
        let mut detail_budget = vc.per_frame;
        let mut gone = Vec::new();
        let mut pop_gone: Vec<u32> = Vec::new();
        let mut unread: Vec<u32> = Vec::new();
        let mut my_sent = 0u32;
        {
            // Others' positions: entities far from everyone are sent less often.
            let others: Vec<[f32; 3]> = {
                let w = self.world.borrow();
                w.players.iter().filter(|(id, _)| **id != me).filter_map(|(_, p)| p.state.map(|s| s.pos)).collect()
            };
            let my_vehicle = local.vehicle.map(|v| v.entity);
            if let Some(v) = my_vehicle
                && !self.used_vehicles.contains(&v)
            {
                self.used_vehicles.push(v);
                if self.used_vehicles.len() > 8 {
                    self.used_vehicles.remove(0);
                }
            }
            let refs: HashMap<GameRef, u32> = self.ents.iter().filter_map(|(id, e)| if let Slot::Live { entity, .. } = e.slot { Some((entity, *id)) } else { None }).collect();
            let mut g = self.game.borrow_mut();
            for (id, e) in self.ents.iter_mut() {
                if e.owner != me {
                    continue;
                }
                let Slot::Live { entity, .. } = e.slot else { continue };
                if self.shared.contains(&entity) && !g.exists(entity) {
                    gone.push((*id, entity));
                    continue;
                }
                let ambient = self.pop_live.contains_key(id);
                if ambient {
                    // Shared population: at the population rate, and let go once our game has
                    // despawned it (a gone reference reads as a dead entity at the origin).
                    if now_ms < e.next_pop_send_ms {
                        continue;
                    }
                    e.next_pop_send_ms = population::next_due(e.next_pop_send_ms, now_ms, self.cfg.population.rate_ms.max(20));
                    if !g.exists(entity) {
                        pop_gone.push(*id);
                        continue;
                    }
                }
                let Some(mut s) = g.entity_state(entity).filter(|s| s.pos != [0.0; 3]) else {
                    if Some(entity) == my_vehicle {
                        unread.push(*id);
                    } else if !g.exists(entity) {
                        // Gone from our game (a wreck cleared, a car the game took back): it read
                        // as dead at the origin and was sent so, blowing its copies up
                        // (2026-12-09). Not sent; let go once it stays gone (a reference can read
                        // as gone for a moment).
                        let since = *e.unread_since.get_or_insert(now_ms);
                        if now_ms.saturating_sub(since) >= GONE_LET_GO_MS {
                            gone.push((*id, entity));
                        }
                    }
                    continue;
                };
                e.unread_since = None;
                // Angular velocity from the rotation since the last sample sent.
                if let Some((r0, t0)) = e.last_rot {
                    let dt = now_ms.saturating_sub(t0) as f32 / 1000.0;
                    if dt > 0.005 && dt < 1.0 {
                        let w = |i: usize| crate::interp::lerp_angle(0.0, s.rot[i] - r0[i], 1.0) / dt;
                        let raw = [w(0), w(1), w(2)];
                        s.ang_vel = [e.ang_vel[0] * 0.3 + raw[0] * 0.7, e.ang_vel[1] * 0.3 + raw[1] * 0.7, e.ang_vel[2] * 0.3 + raw[2] * 0.7];
                    }
                }
                e.last_rot = Some((s.rot, now_ms));
                e.ang_vel = s.ang_vel;
                if self.cfg.population.enabled && !ambient && Some(entity) != my_vehicle {
                    let nearest = others.iter().map(|p| motion::dist(*p, s.pos)).fold(f32::MAX, f32::min);
                    e.sends = e.sends.wrapping_add(1);
                    if e.sends % crate::population::send_every(nearest) != 0 {
                        continue;
                    }
                }
                if e.kind == EntityKind::Ped
                    && let Some((v, seat)) = g.ped_vehicle(entity)
                    && let Some(net) = refs.get(&v)
                {
                    s.vehicle = *net;
                    s.seat = seat;
                }
                if vc.enabled && e.kind == EntityKind::Vehicle && !s.has(entity_flags::DEAD) {
                    // Its switches with every update; its detail about twice a second (at once
                    // the first time), a few vehicles a frame.
                    (s.vehicle_flags, s.vehicle_known) = g.vehicle_switches(entity);
                    if let Some(v) = g.steering(entity) {
                        s.steer = (v.clamp(-1.0, 1.0) * 127.0).round() as i8;
                        s.vehicle_known |= vehicle_flags::STEER;
                    }
                    if let Some([throttle, brake, handbrake]) = g.pedals(entity) {
                        s.throttle = (throttle.clamp(-1.0, 1.0) * 127.0).round() as i8;
                        s.brake = (brake.clamp(0.0, 1.0) * 255.0).round() as u8;
                        s.handbrake = handbrake > 0.0;
                        s.vehicle_known |= vehicle_flags::PEDALS;
                    }
                    if now_ms >= e.next_detail_ms && detail_budget > 0 {
                        detail_budget -= 1;
                        e.next_detail_ms = now_ms + vc.interval_ms.max(100);
                        if let Some(d) = g.vehicle_detail(entity) {
                            details.push((*id, d));
                        }
                    }
                }
                s.time_ms = now_ms as u32;
                if Some(entity) == my_vehicle {
                    my_sent += 1;
                }
                states.push((*id, s));
            }
        }
        self.my_vehicle_sent += my_sent;
        if let Some(v) = local.vehicle
            && now_ms >= self.next_vehicle_report_ms
        {
            if self.next_vehicle_report_ms != 0 {
                let net = self.world.borrow().net_id_of(v.entity);
                let slot = net.and_then(|n| self.ents.get(&n)).map(|e| format!("{:?} owner {}", e.slot, e.owner));
                self.log(&format!("vimp: your vehicle {net:?} (seat {}): {} states sent in 10 s; record {slot:?}", v.seat, self.my_vehicle_sent));
            }
            self.my_vehicle_sent = 0;
            self.next_vehicle_report_ms = now_ms + 10_000;
        }
        if let Some(net) = unread.first()
            && now_ms >= self.next_vehicle_warn_ms
        {
            self.next_vehicle_warn_ms = now_ms + 10_000;
            self.log(&format!("vimp: your vehicle {net} could not be read (no position): not sent"));
        }
        for net_id in pop_gone {
            self.pop_gone_n += 1;
            self.drop_population(net_id);
        }
        for (net_id, entity) in gone {
            self.send(Channel::Reliable, &ClientMsg::EntityDelete { net_id });
            self.ents.remove(&net_id);
            self.shared.remove(&entity);
            let mut w = self.world.borrow_mut();
            w.entities.remove(&net_id);
            w.handles.forget(entity);
        }
        // As many a message as fit one packet (a bigger one is refused and lost).
        let mut packets = vimp_net::fit_unreliable(&states, |c| ClientMsg::EntityStates(c.to_vec()).encode());
        // Sent again every interval: a lost one is made good by the next.
        packets.extend(vimp_net::fit_unreliable(&details, |c| ClientMsg::VehicleDetails(c.to_vec()).encode()));
        if let Some(net) = &self.net {
            net.with_host(|h| {
                for p in packets {
                    h.send(self.conn, Channel::Unreliable, &p);
                }
            });
        }
    }

    /// Announces the entities queued by [`Client::network_entity`].
    fn externals(&mut self) {
        for (entity, kind) in std::mem::take(&mut self.external) {
            let known = self.world.borrow().net_id_of(entity).is_some() || self.pending_creates.values().any(|r| *r == entity);
            if known {
                continue;
            }
            let (model, state) = {
                let mut g = self.game.borrow_mut();
                if !g.exists(entity) {
                    continue;
                }
                (g.entity_model(entity), g.entity_state(entity))
            };
            let Some(s) = state.filter(|_| model != 0) else {
                self.log("vimp: a shared spawn has no model or position; not networked");
                continue;
            };
            let local_id = {
                let mut w = self.world.borrow_mut();
                w.next_local_id = w.next_local_id.wrapping_add(1).max(1);
                w.next_local_id
            };
            self.pending_creates.insert(local_id, entity);
            self.shared.insert(entity);
            self.send(Channel::Reliable, &ClientMsg::EntityCreate { local_id, kind, model, pos: s.pos, heading: s.rot[2], population: false });
        }
    }

    fn requests(&mut self) {
        let reqs = std::mem::take(&mut self.world.borrow_mut().requests);
        for r in reqs {
            match r {
                // A script's own teleport, as it asked: a hold here would undo a freeze it set itself.
                ScriptRequest::Teleport { pos, heading } => self.game.borrow_mut().teleport_local(pos, heading),
                ScriptRequest::Disconnect => self.disconnect("script"),
                ScriptRequest::Create { kind, model, pos, heading, local_id, networked } => {
                    // Spawned here first; registered when it exists (see net_entities).
                    let ticket = self.game.borrow_mut().spawn(kind, model, pos, heading);
                    self.script_spawns.push((ticket, kind, model, pos, heading, local_id, networked));
                }
                ScriptRequest::Delete { entity } => {
                    let net = self.world.borrow().net_id_of(entity);
                    if let Some(net_id) = net {
                        let mine = self.ents.get(&net_id).is_some_and(|e| e.owner == self.world.borrow().me);
                        if mine {
                            self.send(Channel::Reliable, &ClientMsg::EntityDelete { net_id });
                        }
                        self.ents.remove(&net_id);
                        self.world.borrow_mut().entities.remove(&net_id);
                    }
                    self.game.borrow_mut().delete(entity);
                    self.world.borrow_mut().handles.forget(entity);
                }
            }
        }
        let mut still = Vec::new();
        for (ticket, kind, model, pos, heading, local_id, networked) in std::mem::take(&mut self.script_spawns) {
            let st = self.game.borrow_mut().spawn_status(ticket);
            match st {
                SpawnStatus::Pending => still.push((ticket, kind, model, pos, heading, local_id, networked)),
                SpawnStatus::Done(r) if !networked => {
                    let mut w = self.world.borrow_mut();
                    if let Some(h) = w.pending_handles.remove(&local_id) {
                        w.handles.bind(h, r);
                    }
                }
                SpawnStatus::Done(r) => {
                    {
                        let mut w = self.world.borrow_mut();
                        if let Some(h) = w.pending_handles.remove(&local_id) {
                            w.handles.bind(h, r);
                        }
                    }
                    self.pending_creates.insert(local_id, r);
                    self.send(Channel::Reliable, &ClientMsg::EntityCreate { local_id, kind, model, pos, heading, population: false });
                }
                SpawnStatus::Failed(why) => {
                    self.world.borrow_mut().pending_handles.remove(&local_id);
                    self.log(&format!("vimp: script spawn failed: {why}"));
                }
            }
        }
        self.script_spawns = still;
    }

    // ---- remote players

    fn remote_players(&mut self, now_ms: u64) {
        let snap = self.cfg.snap_distance;
        let mc = self.cfg.motion;
        let cc = self.cfg.combat;
        let my_weapon = self.world.borrow().local.map_or(0, |l| l.state.weapon);
        let blame = self.blame.clone();
        let mut damage = Vec::new();
        let ids: Vec<u16> = self.remotes.keys().copied().collect();
        for id in ids {
            let Some(r) = self.remotes.get_mut(&id) else { continue };
            let Some(target) = r.buf.sample(now_ms) else { continue };
            let mut g = self.game.borrow_mut();
            // The ped: spawned with the player's model, respawned if it changes.
            match r.ped.clone() {
                Slot::None => {
                    let t = g.spawn(EntityKind::Ped, target.model, target.pos, target.heading);
                    r.ped = Slot::Spawning { ticket: t, model: target.model };
                }
                Slot::Retry { at_ms } if now_ms >= at_ms => r.ped = Slot::None,
                Slot::Retry { .. } => {}
                Slot::Spawning { ticket, model } => match g.spawn_status(ticket) {
                    SpawnStatus::Pending => {}
                    SpawnStatus::Done(e) => {
                        r.ped = Slot::Live { entity: e, model, ours: true };
                        r.foot.placed = false;
                        // A new copy: its health is looked at afresh (none of the old one's drops).
                        r.health = HealthTrack::default();
                        // A new replica: dressed and given its loadout again.
                        r.look.forget_replica();
                        r.loadout.forget_copy();
                    }
                    SpawnStatus::Failed(why) => {
                        drop(g);
                        self.log(&format!("vimp: player {id}'s ped not created: {why}"));
                        if let Some(r) = self.remotes.get_mut(&id) {
                            r.ped = Slot::Retry { at_ms: now_ms + 2000 };
                        }
                        continue;
                    }
                },
                Slot::Live { entity, model, .. } => {
                    let gone = !g.exists(entity);
                    if model != target.model && target.model != 0 || gone {
                        g.delete(entity);
                        r.ped = Slot::None;
                        r.seated = None;
                        r.weapon = 0;
                        r.pointing = false;
                        if gone {
                            r.lost_ms.push_back(now_ms);
                            while r.lost_ms.front().is_some_and(|&t| now_ms.saturating_sub(t) > LOST_WINDOW_MS) {
                                r.lost_ms.pop_front();
                            }
                            if r.lost_ms.len() >= LOST_MAX {
                                r.lost_ms.clear();
                                r.ped = Slot::Retry { at_ms: now_ms + LOST_PAUSE_MS };
                                drop(g);
                                self.log(&format!(
                                    "vimp: player {id}'s ped was gone {LOST_MAX} times in {} s: not made again for {} s (the game may not know the ones made)",
                                    LOST_WINDOW_MS / 1000,
                                    LOST_PAUSE_MS / 1000
                                ));
                            }
                        }
                        continue;
                    }
                    r.look.dress(&mut *g, &self.cfg.appearance, entity, model);
                    if let Some(s) = r.loadout.stow(&mut *g, &self.cfg.loadout, entity) {
                        let n = r.loadout.weapons.len();
                        g.log(&format!(
                            "vimp: player {id}'s copy: loadout of {n} weapon{} applied ({} given, {} had, {} failed)",
                            if n == 1 { "" } else { "s" },
                            s.given,
                            s.had,
                            s.failed
                        ));
                    }
                    let dead = target.has(flags::DEAD);
                    if cc.combat || cc.friendly_fire {
                        let out = r.health.update(&mut *g, &cc, entity, false, &blame, i32::from(target.health), dead, now_ms);
                        if out.unheld && combat::tell_unheld() {
                            let has = g.health(entity);
                            g.log(&format!("vimp: player {id}'s copy: its player's health {} did not hold here (it has {has:?})", target.health));
                        }
                        if let Some(a) = out.damage {
                            let weapon = if out.cause == combat::Cause::Car { 0 } else { my_weapon };
                            if let Some(line) = combat::log_report(&format!("player {id}'s copy"), &out) {
                                g.log(&line);
                            }
                            damage.push(ClientMsg::Damage { victim: Victim::Player(id), amount: a, weapon });
                        }
                        if out.respawn {
                            // Died here (our bullets, the game's), alive at its player's: remade.
                            g.delete(entity);
                            r.ped = Slot::None;
                            r.seated = None;
                            r.weapon = 0;
                            r.aiming = false;
                            r.pointing = false;
                            continue;
                        }
                    }
                    // In a vehicle: seated in its replica (when it exists here), getting in and out by
                    // the game's own tasks when it can (a player is seen walking up and opening the door).
                    let want = (target.vehicle != 0).then_some((target.vehicle, target.seat));
                    if let Some(b) = r.boarding {
                        let inside = g.ped_vehicle(entity).map(|(v, _)| v);
                        let age = now_ms.saturating_sub(b.since_ms);
                        if b.leaving {
                            if inside.is_none() {
                                // Out: it walks on from where it stands.
                                r.boarding = None;
                                r.foot.placed = true;
                            } else if age > LEAVE_MS || want.is_some() {
                                g.seat_ped(entity, None, 0);
                                r.boarding = None;
                                r.foot.placed = false;
                            }
                        } else if want != Some((b.net, b.seat)) {
                            // Their player got out (or into another) before this one got in: stopped.
                            g.seat_ped(entity, None, 0);
                            r.boarding = None;
                            r.foot.placed = false;
                        } else if inside == Some(b.vehicle) {
                            r.seated = want;
                            r.boarding = None;
                        } else {
                            let far = match (g.entity_pos(entity), g.entity_pos(b.vehicle)) {
                                (Some(p), Some(v)) => dist(p, v) > BOARD_LOST_M,
                                _ => true,
                            };
                            if age > ENTER_MS || far || !g.exists(b.vehicle) {
                                if g.exists(b.vehicle) {
                                    g.seat_ped(entity, Some(b.vehicle), b.seat);
                                    r.seated = want;
                                }
                                r.boarding = None;
                            }
                        }
                    }
                    if r.boarding.is_none() && want != r.seated {
                        let veh = want.and_then(|(v, _)| self.ents.get(&v)).and_then(|e| match e.slot {
                            Slot::Live { entity, .. } => Some(entity),
                            _ => None,
                        });
                        match (want, veh) {
                            (Some((net, seat)), Some(v)) => {
                                // On foot and near: walks to it and gets in; else put in its seat.
                                let near = r.seated.is_none()
                                    && matches!((g.entity_pos(entity), g.entity_pos(v)), (Some(p), Some(q)) if dist(p, q) < BOARD_NEAR_M);
                                if near && g.ped_enter(entity, v, seat) {
                                    r.boarding = Some(Boarding { vehicle: v, net, seat, leaving: false, since_ms: now_ms });
                                } else {
                                    g.seat_ped(entity, Some(v), seat);
                                    r.seated = want;
                                }
                            }
                            (None, _) => {
                                let inside = g.ped_vehicle(entity).map(|(v, _)| v);
                                r.seated = None;
                                match inside {
                                    Some(v) if g.ped_leave(entity, v) => {
                                        r.boarding = Some(Boarding { vehicle: v, net: 0, seat: 0, leaving: true, since_ms: now_ms });
                                    }
                                    _ => {
                                        g.seat_ped(entity, None, 0);
                                        r.foot.placed = false;
                                    }
                                }
                            }
                            _ => {}
                        }
                    } else if let Some((v, seat)) = r.seated
                        && now_ms >= r.next_seat_check_ms
                    {
                        // Still in its seat? (Thrown out, jacked, the car remade): seated again.
                        r.next_seat_check_ms = now_ms + 1000;
                        let veh = self.ents.get(&v).and_then(|e| match e.slot {
                            Slot::Live { entity, .. } => Some(entity),
                            _ => None,
                        });
                        if let Some(ve) = veh
                            && g.ped_vehicle(entity).is_some_and(|(pv, _)| pv != ve)
                        {
                            g.seat_ped(entity, Some(ve), seat);
                        } else if let Some(ve) = veh
                            && g.ped_vehicle(entity).is_none()
                            && g.exists(ve)
                        {
                            g.seat_ped(entity, Some(ve), seat);
                        }
                    }
                    if mc.stance && r.seated.is_none() && r.boarding.is_none() && !dead {
                        // Falls and crouch as its player's: down while they are, then up and put
                        // where they got up (the copy's own fall went its own way).
                        let down = target.has(flags::RAGDOLL);
                        if down != r.foot.down {
                            g.ped_down(entity, down);
                            r.foot.down = down;
                            if !down {
                                g.place_ped(entity, &target);
                                r.foot.next_task_ms = 0;
                            }
                        }
                        let crouch = target.has(flags::CROUCHING) && !down;
                        if crouch != r.foot.crouched {
                            g.ped_crouch(entity, crouch);
                            r.foot.crouched = crouch;
                            r.foot.duck_next_ms = now_ms + motion::DUCK_EVERY_MS;
                        }
                    }
                    // Pointing as its player does, on foot and up.
                    let point = target.has(flags::POINTING) && r.seated.is_none() && r.boarding.is_none() && !dead && !r.foot.down;
                    if point {
                        // Where its player points (every frame: the arm follows).
                        let at = if target.aim == [0.0; 3] { ahead(&target) } else { target.aim };
                        g.ped_point(entity, Some(at));
                    } else if r.pointing {
                        g.ped_point(entity, None);
                    }
                    r.pointing = point;
                    if r.seated.is_none() && r.boarding.is_none() && !dead && !r.foot.down {
                        let cur = g.entity_pos(entity);
                        let err = cur.map_or(f32::MAX, |p| dist(p, target.pos));
                        let snapped = match mc.remote_motion {
                            RemoteMotion::Place => {
                                let snap_now = !r.foot.placed || err > snap;
                                g.drive_ped(entity, &target, snap_now);
                                r.foot.placed = true;
                                snap_now
                            }
                            RemoteMotion::Tasks => drive_on_foot(&mut *g, &mc, &mut r.foot, entity, &target, cur, now_ms),
                        };
                        self.net_stats.players.entry(id).or_default().placed(err, snapped);
                    }
                    if cc.combat && !dead {
                        let drew = target.weapon != r.weapon;
                        if drew {
                            g.ped_weapon(entity, target.weapon);
                            r.weapon = target.weapon;
                        }
                        // The gadget in hand used as its player uses it (lit, raised, fishing):
                        // told on a change and on every draw.
                        let using = gadget_use(&target, r.seated.is_some());
                        if drew || using != r.gadget {
                            g.ped_gadget(entity, target.weapon, using.0, using.1);
                            r.gadget = using;
                        }
                        let aiming = r.seated.is_none() && target.has(flags::AIMING | flags::SHOOTING) && target.aim != [0.0; 3];
                        // Turned to its aim only near its player's spot (their A99: turning a copy
                        // that walks back sends it the wrong way).
                        let near_spot = g.entity_pos(entity).is_some_and(|p| dist(p, target.pos) <= motion::AIM_TURN_M);
                        if aiming && near_spot {
                            g.ped_aim(entity, Some(target.aim), combat::heading_to(target.pos, target.aim));
                        } else if r.aiming {
                            g.ped_aim(entity, None, target.heading);
                        }
                        r.aiming = aiming && near_spot;
                    }
                }
            }
            drop(g);
            let ped = match &self.remotes.get(&id).map(|r| r.ped.clone()) {
                Some(Slot::Live { entity, .. }) => Some(*entity),
                _ => None,
            };
            if let Some(p) = self.world.borrow_mut().players.get_mut(&id) {
                p.ped = ped;
            }
        }
        for m in damage {
            self.send(Channel::Reliable, &m);
        }
    }

    // ---- combat

    /// The local player's shots: one `Shot` a frame while it fires, capped.
    fn shots_out(&mut self, s: &PlayerState, now_ms: u64) {
        if !s.has(flags::SHOOTING) {
            return;
        }
        let gap = 1000 / u64::from(self.cfg.combat.max_shots_per_s.max(1));
        if self.last_shot_ms.is_some_and(|t| now_ms.saturating_sub(t) < gap) {
            return;
        }
        self.last_shot_ms = Some(now_ms);
        // No aim point: straight ahead along the heading.
        let (from, to) = combat::shot_line(s.pos, s.heading, s.aim);
        if self.shots_sent == 0 {
            self.log("vimp: your first shot is sent (the others' games replay it from your copy)");
        }
        self.shots_sent += 1;
        self.send(Channel::Unreliable, &ClientMsg::Shot { from, to, weapon: s.weapon });
    }

    /// Another player's shot: replayed from its replica (a bullet that hurts nobody: hits are the
    /// shooter's to report).
    fn on_shot(&mut self, player: u16, from: [f32; 3], to: [f32; 3], weapon: u32) {
        if !self.cfg.combat.combat {
            return;
        }
        let ped = match self.remotes.get(&player).map(|r| &r.ped) {
            Some(Slot::Live { entity, .. }) => Some(*entity),
            _ => None,
        };
        let now_ms = self.now_ms();
        if self.shots_seen.insert(player) {
            self.log(&format!("vimp: player {player}'s shots arrive: replayed as bullets {}", if ped.is_some() { "from its copy" } else { "(no copy here yet)" }));
        }
        let scare = ped.is_some() && self.scared_by.get(&player).is_none_or(|t| now_ms >= t + SCARE_EVERY_MS);
        let mut g = self.game.borrow_mut();
        match ped {
            Some(p) => {
                let at = g.entity_pos(p).map_or(from, |q| combat::muzzle(q, to));
                g.fire_shot(p, at, to, weapon);
                if scare {
                    // The people around the shooter run, here as on its own screen (ReVIved-MP's A116).
                    g.scare_peds(p, at, SCARE_RADIUS_M);
                }
            }
            None => g.fire_shot([0, 0], from, to, weapon),
        }
        drop(g);
        if scare {
            self.scared_by.retain(|_, t| now_ms < *t + 60_000);
            self.scared_by.insert(player, now_ms);
        }
    }

    /// Damage another player did to our ped or an entity we own: applied here (we own it).
    fn on_damage(&mut self, attacker: u16, victim: Victim, amount: u16, weapon: u32) {
        if !self.cfg.combat.friendly_fire {
            return;
        }
        let by = match self.remotes.get(&attacker).map(|r| &r.ped) {
            Some(Slot::Live { entity, .. }) => *entity,
            _ => [0, 0],
        };
        let me = self.world.borrow().me;
        let target = match victim {
            Victim::Player(p) if p == me => self.world.borrow().local.map(|l| (l.ped, EntityKind::Ped)),
            Victim::Entity(n) => self.ents.get(&n).filter(|e| e.owner == me).and_then(|e| match e.slot {
                Slot::Live { entity, .. } => Some((entity, e.kind)),
                _ => None,
            }),
            Victim::Player(_) => None,
        };
        let Some((e, kind)) = target else { return };
        let (before, fatal) = {
            let mut g = self.game.borrow_mut();
            let before = g.health(e);
            g.apply_damage(e, kind, i32::from(amount), by, weapon);
            (before, g.is_dead(e))
        };
        self.damage_in += 1;
        let n = self.damage_in;
        if n <= 16 || n.is_power_of_two() {
            let what = match victim {
                Victim::Player(_) => "you".to_string(),
                Victim::Entity(id) => format!("your {kind:?} {id}"),
            };
            self.log(&format!("vimp: player {attacker} hurt {what}: {amount} (weapon {weapon:#010x}; health {before:?} before; dead now: {fatal}; report {n})"));
        }
        // FiveM's client game event for it: gameEventTriggered('CEventNetworkEntityDamage',
        // {victim, attacker, ..., fatal, weapon}).
        let (vh, ah) = {
            let mut w = self.world.borrow_mut();
            (w.handles.handle(e), w.handles.handle(by))
        };
        let args = vec![
            Value::str("CEventNetworkEntityDamage"),
            Value::Array(vec![Value::Int(vh), Value::Int(ah), Value::Int(0), Value::Int(0), Value::Int(0), Value::Bool(fatal), Value::Int(i64::from(weapon)), Value::Int(i64::from(amount))]),
        ];
        self.scripts.local_event(&self.world, "gameEventTriggered", args);
    }

    // ---- bug-report capture (`crate::capture`)

    /// Writes a capture file; its name (no folder), or why not.
    pub fn capture(&mut self) -> Result<String, String> {
        let now_ms = self.now_ms();
        if self.last_capture_ms.is_some_and(|t| now_ms.saturating_sub(t) < crate::capture::MIN_GAP_MS) {
            return Err("one a second".into());
        }
        if self.phase != Phase::Ready {
            return Err("not in a session".into());
        }
        let Some(dir) = self.cfg.capture_dir.clone() else { return Err("no folder for it".into()) };
        self.last_capture_ms = Some(now_ms);
        let c = self.capture_now(now_ms);
        let name = crate::capture::file_name(c.unix_s);
        std::fs::create_dir_all(&dir).map_err(|e| e.kind().to_string())?;
        std::fs::write(dir.join(&name), crate::capture::render(&c)).map_err(|e| e.kind().to_string())?;
        self.log(&format!("vimp: capture saved: {name} ({} players, {} entities)", c.players.len(), c.entities.len()));
        Ok(name)
    }

    fn capture_now(&mut self, now_ms: u64) -> crate::capture::Capture {
        use crate::capture::{Capture, EntityRow, NEAREST, PlayerRow};
        let slot_name = |s: &Slot| match s {
            Slot::None => "not made",
            Slot::Spawning { .. } => "being made",
            Slot::Live { .. } => "live",
            Slot::Retry { .. } => "failed, retrying",
        };
        let (me, local, names) = {
            let w = self.world.borrow();
            let names: Vec<(u16, String)> = w.players.iter().map(|(id, p)| (*id, p.name.clone())).collect();
            (w.me, w.local, names)
        };
        let mut c = Capture {
            unix_s: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            now_ms,
            me,
            protocol: vimp_proto::PROTOCOL_VERSION,
            // The variant only: a room code or an address can ride in the others.
            phase: match self.phase {
                Phase::Idle => "idle",
                Phase::LookingUp { .. } => "looking up a room",
                Phase::Connecting => "connecting",
                Phase::Downloading => "downloading",
                Phase::Ready => "ready",
                Phase::Failed(_) => "failed",
            }
            .into(),
            role: format!("{:?}", self.role),
            ..Default::default()
        };
        let mut wanted: Vec<(u16, u8)> = self.coop.wanted.iter().map(|(p, l)| (*p, *l)).collect();
        wanted.sort_unstable();
        c.wanted = wanted;
        let mut g = self.game.borrow_mut();
        for (id, name) in names {
            let mut row = PlayerRow { id, name, ..Default::default() };
            if id == me {
                row.sent = local.map(|l| l.state);
            } else if let Some(r) = self.remotes.get(&id) {
                row.sent = r.buf.latest().copied();
                row.slot = slot_name(&r.ped).into();
                if let Slot::Live { entity, .. } = r.ped {
                    row.here = g.entity_pos(entity);
                    row.here_health = g.health(entity);
                }
            }
            c.players.push(row);
        }
        let at = local.map_or([0.0; 3], |l| l.state.pos);
        let mut ents: Vec<(f32, EntityRow)> = self
            .ents
            .iter()
            .map(|(id, e)| {
                let entity = if let Slot::Live { entity, .. } = e.slot { Some(entity) } else { None };
                let here = entity.and_then(|x| g.entity_pos(x));
                let sent = if e.owner == me { None } else { e.buf.latest().copied() };
                let p = here.or(sent.map(|s| s.pos)).unwrap_or(e.spawn_pos);
                let d = ((p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2) + (p[2] - at[2]).powi(2)).sqrt();
                let row = EntityRow {
                    net_id: *id,
                    kind: e.kind,
                    model: e.model,
                    owner: e.owner,
                    ours: e.owner == me,
                    slot: slot_name(&e.slot).into(),
                    here,
                    here_health: entity.and_then(|x| g.health(x)),
                    sent,
                };
                (d, row)
            })
            .collect();
        ents.sort_by(|a, b| a.0.total_cmp(&b.0));
        c.entities = ents.into_iter().take(NEAREST).map(|(_, r)| r).collect();
        c
    }

    // ---- NPC outfits (ReVIved-MP's A115)

    /// Peds we own: their outfit assets read a few at a time and sent when new or changed. Copies
    /// of others' peds: dressed from theirs, again whenever the copy is remade.
    fn outfits(&mut self, now_ms: u64) {
        if !self.cfg.population.npc_outfits || !self.cfg.appearance.enabled {
            return;
        }
        let me = self.world.borrow().me;
        let owned: Vec<u32> = self.ents.iter().filter(|(_, e)| e.owner == me && e.kind == EntityKind::Ped && matches!(e.slot, Slot::Live { .. })).map(|(id, _)| *id).collect();
        let mut out = Vec::new();
        for id in self.outfit_reads.due(now_ms, &owned) {
            let Some(Slot::Live { entity, .. }) = self.ents.get(&id).map(|e| e.slot.clone()) else { continue };
            let got = self.game.borrow_mut().npc_outfit(entity);
            if let Some(outfit) = self.outfit_reads.read(id, got, now_ms) {
                out.push(ClientMsg::EntityOutfit { entity: id, outfit });
            }
        }
        for m in out {
            self.send(Channel::Reliable, &m);
        }
        self.npc_outfits.retain(|id, _| self.ents.contains_key(id));
        let mut g = self.game.borrow_mut();
        for (id, (outfit, dressed)) in self.npc_outfits.iter_mut() {
            let Some(e) = self.ents.get(id).filter(|e| e.owner != me) else { continue };
            if let Slot::Live { entity, .. } = e.slot
                && *dressed != Some(entity)
            {
                g.dress_npc(entity, *outfit);
                *dressed = Some(entity);
            }
        }
    }

    // ---- police across players (`crate::police`)

    /// A player's copy here (its ped).
    fn copy_of(&self, player: u16) -> Option<GameRef> {
        match self.remotes.get(&player).map(|r| &r.ped) {
            Some(Slot::Live { entity, .. }) => Some(*entity),
            _ => None,
        }
    }

    fn police(&mut self, now_ms: u64) {
        let pc = self.cfg.population;
        let on = pc.enabled && pc.police;
        let me = self.world.borrow().me;
        let Some(local) = self.world.borrow().local else { return };
        // A follower: no stars of its own for standing near the host's chase.
        let host_wanted = match self.role {
            Role::Follower(h) if on => self.coop.wanted.get(&h).is_some_and(|l| *l > 0),
            _ => false,
        };
        if let Some(cap) = self.watcher.want(host_wanted, self.coop.my_wanted.unwrap_or(0)) {
            let line = {
                let mut g = self.game.borrow_mut();
                match cap {
                    police::Cap::Lower => {
                        let before = g.max_wanted();
                        g.set_max_wanted(0);
                        self.watcher.lowered(before);
                        "vimp: police: the player whose NPCs you see is wanted: you get no stars of your own meanwhile".to_string()
                    }
                    police::Cap::Restore(l) => {
                        g.set_max_wanted(l);
                        format!("vimp: police: the chase is over; your maximum wanted level is {l} again")
                    }
                }
            };
            self.log(&line);
        }
        self.police_copies.retain(|id, _| self.ents.contains_key(id));
        let followers = match &self.role {
            Role::Host(f) if on => f.clone(),
            _ => {
                self.police_armed.clear();
                return;
            }
        };
        if now_ms < self.police_scan_ms {
            return;
        }
        self.police_scan_ms = now_ms + police::SCAN_MS;
        let copies: Vec<(u16, GameRef)> = followers.iter().filter_map(|f| self.copy_of(*f).map(|c| (*f, c))).collect();
        let owned: Vec<(u32, GameRef)> = self
            .ents
            .iter()
            .filter(|(_, e)| e.owner == me && e.kind == EntityKind::Ped)
            .filter_map(|(id, e)| if let Slot::Live { entity, .. } = e.slot { Some((*id, entity)) } else { None })
            .collect();
        let mut out = Vec::new();
        let mut officers = Vec::new();
        let mut seen = HashSet::new();
        let mut wanted = Vec::new();
        {
            let mut g = self.game.borrow_mut();
            for (id, e) in owned {
                let Some(c) = g.ped_combat(e) else { continue };
                if c.police
                    && let Some(at) = g.entity_pos(e)
                {
                    officers.push((e, at, c.target));
                }
                if c.weapon == 0 || g.is_dead(e) {
                    continue;
                }
                seen.insert(id);
                let target = c.target.and_then(|t| if t == local.ped { Some(me) } else { copies.iter().find(|(_, p)| *p == t).map(|(f, _)| *f) }).unwrap_or(SERVER_ID);
                if let Some(m) = self.police_armed.entry(id).or_default().update(id, &c, target, now_ms) {
                    out.push(m);
                }
            }
            for &(f, copy) in &copies {
                if self.coop.wanted.get(&f).is_some_and(|l| *l > 0)
                    && let Some(at) = g.entity_pos(copy)
                {
                    wanted.push((f, copy, at));
                }
            }
            for (cop, copy) in self.dispatch.pass(now_ms, &wanted, &officers) {
                g.task_combat(cop, copy);
            }
        }
        let gone: Vec<u32> = self.police_armed.keys().filter(|k| !seen.contains(k)).copied().collect();
        for k in gone {
            self.police_armed.remove(&k);
            out.push(police::Armed::gone(k));
        }
        for m in out {
            self.send(Channel::Reliable, &ClientMsg::EntityCombat(m));
        }
    }

    /// A population host's armed ped: its copy here holds the gun and fires the new shots at the
    /// player it fights (hurting only us: another player's game plays its own copy's shots).
    fn on_entity_combat(&mut self, c: vimp_proto::EntityCombat) {
        let pc = self.cfg.population;
        if !pc.police || !self.cfg.combat.combat {
            return;
        }
        let me = self.world.borrow().me;
        let Some(copy) = self.ents.get(&c.entity).filter(|e| e.owner != me && e.kind == EntityKind::Ped).and_then(|e| if let Slot::Live { entity, .. } = e.slot { Some(entity) } else { None }) else {
            return;
        };
        if c.weapon == 0 {
            if self.police_copies.remove(&c.entity).is_some_and(|p| p.weapon != 0) {
                self.game.borrow_mut().ped_weapon(copy, 0);
            }
            return;
        }
        let rec = self.police_copies.entry(c.entity).or_default();
        let had = rec.weapon;
        let fresh = rec.heard(&c);
        let target = if c.target == me { self.world.borrow().local.map(|l| l.ped) } else { self.copy_of(c.target) };
        let mut g = self.game.borrow_mut();
        if had != c.weapon {
            g.ped_weapon(copy, c.weapon);
        }
        let (Some(t), Some(at)) = (target, g.entity_pos(copy)) else { return };
        let Some(aim) = g.entity_pos(t) else { return };
        for i in 0..u32::from(fresh) {
            let to = police::spread(aim, self.police_bullets.wrapping_add(i));
            let from = combat::muzzle(at, to);
            let damage = if c.target == me { police::NPC_BULLET_DAMAGE } else { 0 };
            g.fire_bullet(copy, from, to, c.weapon, damage);
        }
        self.police_bullets = self.police_bullets.wrapping_add(u32::from(fresh));
    }

    // ---- networked entities

    fn net_entities(&mut self, now_ms: u64) {
        let me = self.world.borrow().me;
        let mc = self.cfg.motion;
        let cc = self.cfg.combat;
        let pc = self.cfg.population;
        let vc = self.cfg.vehicles;
        let (my_vehicle, my_weapon, my_pos) = self.world.borrow().local.map_or((None, 0, None), |l| (l.vehicle.map(|v| v.entity), l.state.weapon, Some(l.state.pos)));
        let blame = self.blame.clone();
        let mut damage = Vec::new();
        // Replicas to make: nearest first, a few at a time; none beyond the cull range.
        let spawning = self.ents.values().filter(|e| matches!(e.slot, Slot::Spawning { .. })).count();
        let mut to_spawn: Vec<(u32, f32)> = Vec::new();
        let ids: Vec<u32> = self.ents.keys().copied().collect();
        for id in ids {
            let Some(e) = self.ents.get_mut(&id) else { continue };
            let at = e.buf.latest().map_or(e.spawn_pos, |s| s.pos);
            let d = my_pos.map_or(0.0, |p| dist(p, at));
            let culled = e.owner != me && pc.cull_range > 0.0 && d > pc.cull_range;
            let mut g = self.game.borrow_mut();
            match e.slot.clone() {
                Slot::None if culled => {}
                Slot::None => to_spawn.push((id, d)),
                Slot::Retry { at_ms } if now_ms >= at_ms => e.slot = Slot::None,
                Slot::Retry { .. } => {}
                Slot::Spawning { ticket, model } => match g.spawn_status(ticket) {
                    SpawnStatus::Pending => {}
                    SpawnStatus::Done(r) => {
                        e.slot = Slot::Live { entity: r, model, ours: true };
                        // A new replica: its vehicle detail is applied whole, its health looked at afresh.
                        e.vehicle.forget_replica();
                        e.health = HealthTrack::default();
                        // Guarded (invincible here) only with friendly fire off: guarded, shots and rams
                        // never took health off it, so nothing reached its owner and others' cars
                        // could not be destroyed (2026-12-09). Unguarded, combat puts its health back
                        // each frame and sends the damage to its owner.
                        e.guarded = e.kind == EntityKind::Vehicle && e.owner != me && !(cc.combat && cc.friendly_fire);
                        if e.guarded {
                            g.guard_replica(r, true);
                        }
                        drop(g);
                        if let Some(info) = self.world.borrow_mut().entities.get_mut(&id) {
                            info.game = Some(r);
                        }
                        continue;
                    }
                    SpawnStatus::Failed(why) => {
                        e.slot = Slot::Retry { at_ms: now_ms + 3000 };
                        if self.spawn_fails_told < 20 {
                            self.spawn_fails_told += 1;
                            let line = format!("vimp: {:?} {id} (model {:#x}) of player {} could not be made here: {why}; trying again in 3 s", e.kind, e.model, e.owner);
                            g.log(&line);
                        }
                    }
                },
                Slot::Live { entity, ours, .. } => {
                    if e.owner == me {
                        if e.guarded {
                            g.guard_replica(entity, false);
                            e.guarded = false;
                        }
                        continue;
                    }
                    if !e.guarded && e.kind == EntityKind::Vehicle && (ours || e.adopted) && !(cc.combat && cc.friendly_fire) {
                        g.guard_replica(entity, true);
                        e.guarded = true;
                    }
                    if culled && ours && my_vehicle != Some(entity) {
                        // Too far to matter: removed here until it comes near again.
                        g.delete(entity);
                        e.slot = Slot::None;
                        e.placed = false;
                        e.foot = Foot::default();
                        e.seated = None;
                        drop(g);
                        let mut w = self.world.borrow_mut();
                        if let Some(info) = w.entities.get_mut(&id) {
                            info.game = None;
                        }
                        w.handles.forget(entity);
                        continue;
                    }
                    // A replica: follow the owner's stream.
                    let Some(target) = e.buf.sample(now_ms) else { continue };
                    if (cc.combat || cc.friendly_fire) && e.kind != EntityKind::Object {
                        let out = e.health.update(&mut *g, &cc, entity, e.kind == EntityKind::Vehicle, &blame, i32::from(target.health), target.has(entity_flags::DEAD), now_ms);
                        if out.unheld && combat::tell_unheld() {
                            let has = g.health(entity);
                            g.log(&format!("vimp: {:?} {id} of player {}: its owner's health {} did not hold here (it has {has:?})", e.kind, e.owner, target.health));
                        }
                        if let Some(a) = out.damage {
                            let weapon = if out.cause == combat::Cause::Car { 0 } else { my_weapon };
                            if let Some(line) = combat::log_report(&format!("{:?} {id} of player {}", e.kind, e.owner), &out) {
                                g.log(&line);
                            }
                            damage.push(ClientMsg::Damage { victim: Victim::Entity(id), amount: a, weapon });
                        }
                        if out.respawn && my_vehicle != Some(entity) {
                            if e.adopted {
                                // A car of this game: left as it is, and a copy made instead.
                                g.guard_replica(entity, false);
                                e.adopted = false;
                                e.guarded = false;
                            } else {
                                g.delete(entity);
                            }
                            e.slot = Slot::None;
                            e.placed = false;
                            e.foot = Foot::default();
                            e.seated = None;
                            drop(g);
                            let mut w = self.world.borrow_mut();
                            if let Some(info) = w.entities.get_mut(&id) {
                                info.game = None;
                            }
                            w.handles.forget(entity);
                            continue;
                        }
                        if target.has(entity_flags::DEAD) {
                            // A body: left where it fell. A wreck: where its owner's is (2026-12-09:
                            // one lay 18 m from it, thrown by its own explosion here), then left be.
                            // Its owner's newest report, not the interpolated target: the dead flag
                            // comes with the newer sample once halfway, so the target can still be
                            // short of the wreck (2026-12-11: a copy left 1.1 m short of its owner's).
                            if e.kind == EntityKind::Vehicle {
                                let wreck = e.buf.latest().copied().filter(|s| s.has(entity_flags::DEAD)).unwrap_or(target);
                                if g.entity_pos(entity).is_none_or(|p| dist(p, wreck.pos) > WRECK_SNAP_M) {
                                    g.drive_entity(entity, &EntityState { vel: [0.0; 3], ..wreck }, true);
                                }
                            }
                            continue;
                        }
                    }
                    if e.kind == EntityKind::Ped {
                        // A ped clone: in its vehicle's clone, or walking by tasks.
                        let want = (target.vehicle != 0).then_some((target.vehicle, target.seat));
                        if want != e.seated {
                            match want {
                                Some((v, seat)) => {
                                    if let Some(Slot::Live { entity: ve, .. }) = self.ents.get(&v).map(|x| x.slot.clone()) {
                                        g.seat_ped(entity, Some(ve), seat);
                                        if let Some(e) = self.ents.get_mut(&id) {
                                            e.seated = want;
                                        }
                                    }
                                }
                                None => {
                                    g.seat_ped(entity, None, 0);
                                    e.seated = None;
                                    e.foot.placed = false;
                                }
                            }
                        }
                        let Some(e) = self.ents.get_mut(&id) else { continue };
                        if e.seated.is_some() || want.is_some() {
                            continue;
                        }
                        // Down where its original is down (knocked over, shot and lying there):
                        // not walked meanwhile; up again when it gets up (ReVIved-MP's A112).
                        let down = target.has(entity_flags::DOWN);
                        if down != e.down {
                            g.ped_down(entity, down);
                            e.down = down;
                        }
                        if down {
                            e.placed = true;
                            continue;
                        }
                        let ps = PlayerState { time_ms: target.time_ms, pos: target.pos, heading: target.rot[2], vel: target.vel, ..Default::default() };
                        let cur = g.entity_pos(entity);
                        let err = cur.map_or(f32::MAX, |p| dist(p, target.pos));
                        match mc.remote_motion {
                            RemoteMotion::Tasks => {
                                drive_on_foot(&mut *g, &mc, &mut e.foot, entity, &ps, cur, now_ms);
                            }
                            RemoteMotion::Place => g.drive_entity(entity, &target, !e.placed || err > 8.0),
                        }
                        e.placed = true;
                        continue;
                    }
                    if vc.enabled && e.kind == EntityKind::Vehicle {
                        // Only what changed since it was last applied.
                        for op in e.vehicle.take_ops(target.vehicle_flags, target.vehicle_known) {
                            g.vehicle_op(entity, &op);
                        }
                    }
                    let cur = g.entity_pos(entity);
                    let err = cur.map_or(f32::MAX, |p| dist(p, target.pos));
                    if mc.vehicle_blend && e.kind == EntityKind::Vehicle {
                        // From its owner's newest state, not the delayed one.
                        let (newest, age_ms) = e.buf.newest_age(now_ms, (motion::lin::PREDICT_MAX_S * 1000.0) as i64).unwrap_or((target, 0));
                        let (err, warped, behind, kept, yaw_off) = blend_vehicle(&mut *g, &mc, e, entity, &newest, age_ms, cur, now_ms);
                        let st = self.net_stats.entities.entry(id).or_default();
                        st.placed(err, warped);
                        st.probe(behind, kept, yaw_off);
                        e.placed = true;
                        continue;
                    }
                    if e.kind == EntityKind::Vehicle {
                        let snapped = !e.placed || err > mc.vehicle_snap;
                        self.net_stats.entities.entry(id).or_default().placed(err, snapped);
                    }
                    if mc.vehicle_smoothing && e.kind == EntityKind::Vehicle {
                        steer_vehicle(&mut *g, &mc, e, entity, &target, cur, err, now_ms);
                    } else if e.kind == EntityKind::Vehicle {
                        place_vehicle(&mut *g, &mc, e, entity, &target, err);
                    } else {
                        let snap = !e.placed || err > 8.0;
                        g.drive_entity(entity, &target, snap);
                    }
                    e.placed = true;
                }
            }
        }
        to_spawn.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        // Another player's car this game already has (a parked car both games show, the one they
        // just got into): that car stands for it, not a second one made on top of it.
        let ids: Vec<u32> = to_spawn.iter().map(|(id, _)| *id).collect();
        let adopted = self.adopt_twins(&ids, me, my_vehicle);
        to_spawn.retain(|(id, _)| !adopted.contains(id));
        let room = if pc.max_spawning == 0 { usize::MAX } else { pc.max_spawning.saturating_sub(spawning) };
        for (id, _) in to_spawn.into_iter().take(room) {
            let Some(e) = self.ents.get_mut(&id) else { continue };
            let (pos, heading) = e.buf.latest().map_or((e.spawn_pos, e.heading), |s| (s.pos, s.rot[2]));
            let t = self.game.borrow_mut().spawn(e.kind, e.model, pos, heading);
            e.slot = Slot::Spawning { ticket: t, model: e.model };
        }
        for m in damage {
            self.send(Channel::Reliable, &m);
        }
    }

    /// For other players' vehicles with no replica yet: a car of the model this game already has
    /// where one was networked or is now (within [`veh::TWIN_RADIUS`], nobody at the wheel) is taken
    /// to stand for it. One listing of the game's vehicles for all of them (a listing is a pool walk).
    /// One of our own shared ambient cars may be a twin: it stops being shared (one car, not two
    /// records of it). Each vehicle is searched for once. Returns the ids that took a twin.
    fn adopt_twins(&mut self, ids: &[u32], me: u16, my_vehicle: Option<GameRef>) -> HashSet<u32> {
        let guard = !(self.cfg.combat.combat && self.cfg.combat.friendly_fire);
        let mut want: Vec<(u32, u64, Vec<[f32; 3]>)> = Vec::new();
        for &id in ids {
            let Some(e) = self.ents.get_mut(&id) else { continue };
            if e.kind != EntityKind::Vehicle || e.owner == me || e.twin_checked || !matches!(e.slot, Slot::None) {
                continue;
            }
            e.twin_checked = true;
            let mut at = vec![e.spawn_pos];
            if let Some(s) = e.buf.latest()
                && dist(s.pos, e.spawn_pos) > 0.5
            {
                at.push(s.pos);
            }
            want.push((id, e.model, at));
        }
        let mut done = HashSet::new();
        if want.is_empty() {
            return done;
        }
        let points: Vec<[f32; 3]> = want.iter().flat_map(|w| w.2.iter().copied()).collect();
        let near = self.game.borrow_mut().vehicles_near(&points, veh::TWIN_RADIUS);
        if near.is_empty() {
            return done;
        }
        let shared: HashMap<GameRef, u32> = self.pop_live.iter().map(|(n, r)| (*r, *n)).collect();
        let mut taken = self.game_refs();
        taken.retain(|r| !shared.contains_key(r));
        taken.extend(my_vehicle);
        let mut keep = taken.clone();
        keep.extend(shared.keys().copied());
        keep.extend(self.used_vehicles.iter().copied());
        for (id, model, at) in want {
            let Some(twin) = veh::pick_twin(model, &at, &near, &taken, veh::TWIN_RADIUS) else {
                // No twin: a parked car of another model on the spot goes first (their A95).
                let spot = at.last().copied().unwrap_or([0.0; 3]);
                for b in veh::pick_blockers(spot, &near, &keep, veh::BLOCKER_RADIUS) {
                    keep.insert(b);
                    self.pop_known.remove(&b);
                    self.game.borrow_mut().delete(b);
                    self.log(&format!("vimp: a parked car stood where vehicle {id} (model {model:#x}) is made: removed first"));
                }
                continue;
            };
            taken.insert(twin);
            if let Some(&n) = shared.get(&twin) {
                self.drop_population(n);
            }
            self.pop_known.remove(&twin);
            {
                let mut g = self.game.borrow_mut();
                g.adopt_vehicle(twin);
                g.guard_replica(twin, guard);
            }
            let Some(e) = self.ents.get_mut(&id) else { continue };
            e.slot = Slot::Live { entity: twin, model, ours: false };
            e.adopted = true;
            e.guarded = guard;
            e.placed = false;
            e.vehicle.forget_replica();
            let owner = e.owner;
            if let Some(info) = self.world.borrow_mut().entities.get_mut(&id) {
                info.game = Some(twin);
            }
            self.log(&format!("vimp: player {owner}'s vehicle {id} (model {model:#x}) is a car this game already has: that car is used, no copy made"));
            done.insert(id);
        }
        done
    }

    // ---- population

    /// Stops sharing our population: networked ambient entities are let go (the game keeps them).
    fn unshare_population(&mut self) {
        let live: Vec<u32> = self.pop_live.keys().copied().collect();
        for net_id in live {
            self.drop_population(net_id);
        }
        self.pop_pending.clear();
    }

    fn drop_population(&mut self, net_id: u32) {
        if let Some(r) = self.pop_live.remove(&net_id) {
            self.pop_dropped_n += 1;
            self.send(Channel::Reliable, &ClientMsg::EntityDelete { net_id });
            self.ents.remove(&net_id);
            let mut w = self.world.borrow_mut();
            w.entities.remove(&net_id);
            w.handles.forget(r);
        }
    }

    /// One frame of population sync (see [`crate::population`]).
    fn population(&mut self, now_ms: u64) {
        let pc = self.cfg.population;
        if !pc.enabled {
            return;
        }
        let Some(local) = self.world.borrow().local else { return };
        if now_ms >= self.next_pop_report_ms {
            self.next_pop_report_ms = now_ms + 15_000;
            let replicas = self.ents.values().filter(|e| e.owner != self.world.borrow().me && matches!(e.slot, Slot::Live { .. })).count();
            let line = format!(
                "vimp: population status: {:?}, listing {}, networked here {} (in 15 s: {} shared, {} let go, {} despawned first), others' copies shown {}, own ambient deleted {}",
                self.role,
                if self.pop_listed { "yes" } else { "no (sampling)" },
                self.pop_live.len(),
                self.pop_shared_n,
                self.pop_dropped_n,
                self.pop_gone_n,
                replicas,
                self.pop_deleted
            );
            (self.pop_shared_n, self.pop_dropped_n, self.pop_gone_n) = (0, 0, 0);
            self.log(&line);
        }
        match self.role.clone() {
            Role::Solo => {}
            Role::Follower(host) => {
                self.game.borrow_mut().suppress_population();
                // The sync area: around the midpoint of the host and us (where the host's game has
                // its population); our own position until the host's is known.
                let host_pos = self.world.borrow().players.get(&host).and_then(|p| p.state).map(|s| s.pos);
                let centre = host_pos.map_or(local.state.pos, |h| population::midpoint(h, local.state.pos));
                if pc.cleanup && self.pop_listed {
                    // The game lists its entities: those in the area are listed each pass and go a
                    // few a frame.
                    match self.scan_ambient(now_ms, &[centre], pc.radius) {
                        Ok(Some(found)) => self.pop_doomed = found,
                        Ok(None) => {}
                        Err(()) => {
                            self.pop_listed = false;
                            self.pop_doomed.clear();
                        }
                    }
                    let mine: HashSet<GameRef> = self.game_refs();
                    let mut g = self.game.borrow_mut();
                    for _ in 0..pc.probes_per_frame {
                        let Some((e, kind)) = self.pop_doomed.pop() else { break };
                        if mine.contains(&e) || e == local.ped || local.vehicle.is_some_and(|v| v.entity == e) || self.used_vehicles.contains(&e) || !g.exists(e) {
                            continue;
                        }
                        if kind == EntityKind::Vehicle
                            && let Some(d) = g.vehicle_driver(e)
                            && d != local.ped
                            && !mine.contains(&d)
                        {
                            g.delete(d);
                        }
                        g.delete(e);
                        self.pop_deleted += 1;
                    }
                } else if pc.cleanup {
                    // Our game's own ambient peds and cars in the area go: what we see is the host's.
                    let mine: HashSet<GameRef> = self.game_refs();
                    for _ in 0..pc.probes_per_frame {
                        let (off, r) = population::probe(self.probe_cursor);
                        self.probe_cursor = self.probe_cursor.wrapping_add(1);
                        let at = [centre[0] + off[0], centre[1] + off[1], centre[2]];
                        if dist(at, centre) > pc.radius {
                            continue;
                        }
                        let kind = if self.probe_cursor % 2 == 0 { EntityKind::Ped } else { EntityKind::Vehicle };
                        let mut g = self.game.borrow_mut();
                        if let Some(e) = g.closest_ambient(kind, at, r)
                            && !mine.contains(&e)
                            && e != local.ped
                            && local.vehicle.is_none_or(|v| v.entity != e)
                            && !self.used_vehicles.contains(&e)
                        {
                            if kind == EntityKind::Vehicle
                                && let Some(d) = g.vehicle_driver(e)
                                && d != local.ped
                                && !mine.contains(&d)
                            {
                                g.delete(d);
                            }
                            g.delete(e);
                            self.pop_deleted += 1;
                        }
                    }
                }
            }
            Role::Host(followers) => {
                let centres: Vec<[f32; 3]> = {
                    let w = self.world.borrow();
                    let others: Vec<[f32; 3]> = followers.iter().filter_map(|f| w.players.get(f).and_then(|p| p.state).map(|s| s.pos)).collect();
                    population::centres(local.state.pos, &others)
                };
                if centres.is_empty() {
                    return;
                }
                // Found a little past the radius: those shared stay until KEEP x the radius.
                let search = pc.radius * population::KEEP;
                // Find: a few probes a frame in the area, unless the game lists its entities.
                let mine: HashSet<GameRef> = self.game_refs();
                let probes = if self.pop_listed { 0 } else { pc.probes_per_frame };
                for _ in 0..probes {
                    let i = self.probe_cursor;
                    self.probe_cursor = self.probe_cursor.wrapping_add(1);
                    let c = centres[(i / population::probe_count()) % centres.len()];
                    let (off, r) = population::probe(i);
                    let at = [c[0] + off[0], c[1] + off[1], c[2]];
                    if dist(at, c) > search {
                        continue;
                    }
                    let kind = if i % 2 == 0 { EntityKind::Ped } else { EntityKind::Vehicle };
                    let found = self.game.borrow_mut().closest_ambient(kind, at, r);
                    if let Some(e) = found
                        && !mine.contains(&e)
                        && e != local.ped
                        && local.vehicle.is_none_or(|v| v.entity != e)
                    {
                        self.pop_known.insert(e, kind);
                    }
                }
                if self.pop_listed {
                    match self.scan_ambient(now_ms, &centres, search) {
                        Ok(Some(found)) => {
                            for (e, kind) in found {
                                if !mine.contains(&e) && e != local.ped && local.vehicle.is_none_or(|v| v.entity != e) {
                                    self.pop_known.insert(e, kind);
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(()) => self.pop_listed = false,
                    }
                } else if now_ms >= self.next_pop_pass_ms {
                    self.next_pop_pass_ms = now_ms + 250;
                    // Listing is tried again from the next tick (a failed one may have been passing).
                    self.pop_listed = true;
                }
                // Choose and share ten times a second (rate_ms), from what is known so far.
                if now_ms < self.next_pop_select_ms {
                    return;
                }
                self.next_pop_select_ms = population::next_due(self.next_pop_select_ms, now_ms, pc.rate_ms.max(20));
                let t = Instant::now();
                self.select_population(&centres, &local);
                self.tick_times.part("pop-select", t);
            }
        }
    }

    /// A listing of the game's ambient peds and vehicles near `centres`, spread over ticks: started
    /// at most every second with one `list_entities` per kind, then checked for ~1.5 ms a tick.
    /// `Ok(Some(found))` when a listing completes, `Ok(None)` while one is under way or none is
    /// due, `Err(())` when the game cannot list (population is sampled instead).
    fn scan_ambient(&mut self, now_ms: u64, centres: &[[f32; 3]], radius: f32) -> Result<Option<Vec<(GameRef, EntityKind)>>, ()> {
        if !self.pop_scanning {
            if now_ms < self.next_pop_pass_ms {
                return Ok(None);
            }
            // One kind a listing, each every second: both at once took 18-28 ms of the script
            // thread every second, a hitch (larp's world_get_all, 2026-12-08), and traffic a second
            // old is fresh enough to share. What is found is added to what is known.
            self.next_pop_pass_ms = now_ms + 500;
            let t = Instant::now();
            let kind = if self.pop_list_vehicles { EntityKind::Vehicle } else { EntityKind::Ped };
            self.pop_list_vehicles = !self.pop_list_vehicles;
            let all: Vec<(GameRef, EntityKind)> = self.game.borrow_mut().list_entities(kind).ok_or(())?.into_iter().map(|e| (e, kind)).collect();
            self.pop_scan = all;
            self.pop_scan_found.clear();
            self.pop_scanning = true;
            self.tick_times.part("pop-list", t);
            return Ok(None);
        }
        let started = Instant::now();
        {
            let mut g = self.game.borrow_mut();
            let mut checked = 0;
            while checked < 8 || started.elapsed() < std::time::Duration::from_micros(1500) {
                let Some((e, kind)) = self.pop_scan.pop() else { break };
                checked += 1;
                if g.is_ambient_near(e, kind, centres, radius) {
                    self.pop_scan_found.push((e, kind));
                }
            }
        }
        self.tick_times.part("pop-check", started);
        if !self.pop_scan.is_empty() {
            return Ok(None);
        }
        self.pop_scanning = false;
        Ok(Some(std::mem::take(&mut self.pop_scan_found)))
    }

    /// Game entities vimp already knows (replicas, owned, remote players' peds).
    fn game_refs(&self) -> HashSet<GameRef> {
        let mut s: HashSet<GameRef> = self.ents.values().filter_map(|e| if let Slot::Live { entity, .. } = e.slot { Some(entity) } else { None }).collect();
        s.extend(self.remotes.values().filter_map(|r| if let Slot::Live { entity, .. } = r.ped { Some(entity) } else { None }));
        s.extend(self.pending_creates.values().copied());
        s
    }

    /// The host's selection: the nearest ambient peds and vehicles to its followers are
    /// networked (drivers with their cars), the rest let go.
    fn select_population(&mut self, centres: &[[f32; 3]], local: &crate::game::LocalPlayer) {
        let pc = self.cfg.population;
        let nearest = |p: [f32; 3]| centres.iter().map(|c| dist(*c, p)).fold(f32::MAX, f32::min);
        let live: HashMap<GameRef, u32> = self.pop_live.iter().map(|(n, r)| (*r, *n)).collect();
        let mut peds = Vec::new();
        let mut vehicles = Vec::new();
        let mut gone = Vec::new();
        {
            let mut g = self.game.borrow_mut();
            for (&e, &kind) in &self.pop_known {
                let pos = if g.exists(e) { g.entity_pos(e) } else { None };
                let Some(pos) = pos else {
                    gone.push(e);
                    continue;
                };
                let d = nearest(pos);
                if d > pc.radius * population::KEEP && !live.contains_key(&e) {
                    gone.push(e);
                    continue;
                }
                match kind {
                    EntityKind::Vehicle => vehicles.push((e, d)),
                    _ => peds.push((e, d)),
                }
            }
        }
        for e in &gone {
            self.pop_known.remove(e);
        }
        let shared: HashSet<GameRef> = live.keys().copied().collect();
        let chosen_vehicles = population::choose(vehicles, &shared, pc.radius, pc.max_vehicles);
        // Drivers first: a shared car is driven, not empty.
        let mut chosen: Vec<(GameRef, EntityKind)> = chosen_vehicles.iter().map(|v| (*v, EntityKind::Vehicle)).collect();
        let mut ped_budget = pc.max_peds;
        {
            let mut g = self.game.borrow_mut();
            for v in &chosen_vehicles {
                if ped_budget == 0 {
                    break;
                }
                if let Some(d) = g.vehicle_driver(*v)
                    && d != local.ped
                    && !chosen.iter().any(|(c, _)| *c == d)
                {
                    chosen.push((d, EntityKind::Ped));
                    self.pop_known.insert(d, EntityKind::Ped);
                    ped_budget -= 1;
                }
            }
        }
        for p in population::choose(peds, &shared, pc.radius, pc.max_peds) {
            if ped_budget == 0 {
                break;
            }
            if !chosen.iter().any(|(c, _)| *c == p) {
                chosen.push((p, EntityKind::Ped));
                ped_budget -= 1;
            }
        }
        // Let go of what is no longer chosen (or gone).
        let keep: HashSet<GameRef> = chosen.iter().map(|(e, _)| *e).collect();
        let drop: Vec<u32> = self.pop_live.iter().filter(|(_, r)| !keep.contains(*r)).map(|(n, _)| *n).collect();
        for n in drop {
            self.drop_population(n);
        }
        // Network the new ones: vehicles before peds (a driver needs its car's net id), a few a pass.
        chosen.sort_by_key(|(_, k)| if *k == EntityKind::Vehicle { 0 } else { 1 });
        let mut budget = 8usize;
        let known = self.game_refs();
        for (e, kind) in chosen {
            if budget == 0 {
                break;
            }
            if live.contains_key(&e) || self.pop_pending.contains(&e) || known.contains(&e) {
                continue;
            }
            let (model, state) = {
                let mut g = self.game.borrow_mut();
                (g.entity_model(e), g.entity_state(e))
            };
            let Some(s) = state.filter(|_| model != 0) else { continue };
            let local_id = {
                let mut w = self.world.borrow_mut();
                w.next_local_id = w.next_local_id.wrapping_add(1).max(1);
                w.next_local_id
            };
            self.pending_creates.insert(local_id, e);
            self.pop_pending.insert(e);
            self.send(Channel::Reliable, &ClientMsg::EntityCreate { local_id, kind, model, pos: s.pos, heading: s.rot[2], population: true });
            self.pop_shared_n += 1;
            budget -= 1;
        }
    }

    // ---- UI

    pub fn status(&self) -> Status {
        let w = self.world.borrow();
        let mut players: Vec<(u16, String, u32)> = w.players.iter().map(|(id, p)| (*id, p.name.clone(), 0)).collect();
        if let Some(net) = &self.net
            && let Some(s) = net.with_host(|h| h.stats(self.conn))
            && let Some(me) = players.iter_mut().find(|p| p.0 == w.me)
        {
            me.2 = s.rtt_ms as u32;
        }
        Status { hosting: self.hosting, connected: self.phase == Phase::Ready, players }
    }

    fn draw(&mut self, now_ms: u64) {
        self.ui.nui_focus = self.scripts.wants_focus();
        let page = self.scripts.page();
        let menu = if self.ui.menu_open() { self.ui.menu_text(&self.status()) } else { page };
        let hud = if self.download_progress.is_some() {
            self.ui.hud_text_with_status(now_ms, Some(&self.status_line))
        } else {
            self.ui.hud_text(now_ms)
        };
        let mut g = self.game.borrow_mut();
        if menu != self.shown_menu {
            g.show_menu(menu.as_deref());
            self.shown_menu = menu;
        }
        if hud != self.shown_hud {
            g.show_hud(hud.as_deref());
            self.shown_hud = hud;
        }
        g.hold_input(self.ui.wants_input());
    }

    /// Remote players whose ped exists here (for tests and the status line).
    pub fn remote_peds(&self) -> Vec<(u16, GameRef)> {
        self.remotes
            .iter()
            .filter_map(|(id, r)| match r.ped {
                Slot::Live { entity, .. } if valid(entity) => Some((*id, entity)),
                _ => None,
            })
            .collect()
    }

    /// Networked entities and their game entity here, if any.
    pub fn entity_refs(&self) -> Vec<(u32, u16, Option<GameRef>)> {
        self.ents
            .iter()
            .map(|(id, e)| (*id, e.owner, if let Slot::Live { entity, .. } = e.slot { Some(entity) } else { None }))
            .collect()
    }

    /// Sends a server event (TriggerServerEvent from Rust).
    pub fn trigger_server(&mut self, name: &str, args: Vec<Value>) {
        self.send(Channel::Reliable, &ClientMsg::Event { name: name.into(), payload: Value::Array(args).to_msgpack() });
    }

    pub fn server_addr(&self) -> Option<SocketAddr> {
        self.server
    }

    /// The newest state received for a networked entity (as its owner sent it).
    pub fn entity_latest(&self, id: u32) -> Option<EntityState> {
        self.ents.get(&id).and_then(|e| e.buf.latest().copied())
    }

    /// A vehicle's detail as last received from its owner (looks, damage, lock...), if any.
    pub fn vehicle_detail_of(&self, id: u32) -> Option<&VehicleDetail> {
        self.ents.get(&id).and_then(|e| e.vehicle.detail())
    }

    /// Another player's look as last received (model, worn items), if any.
    pub fn look_of(&self, player: u16) -> Option<(u64, &[u64])> {
        self.remotes.get(&player).filter(|r| r.look.generation != 0).map(|r| (r.look.model, r.look.items.as_slice()))
    }

    /// Another player's loadout as last received (the weapons they carry), if any.
    pub fn loadout_of(&self, player: u16) -> Option<&[u32]> {
        self.remotes.get(&player).filter(|r| r.loadout.generation != 0).map(|r| r.loadout.weapons.as_slice())
    }

    pub fn me(&self) -> u16 {
        if self.phase == Phase::Ready { self.world.borrow().me } else { SERVER_ID }
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    motion::dist(a, b)
}

/// `remote_motion = tasks`: a remote player on foot, moved by the game's locomotion. Re-tasked
/// every `task_interval_ms` (and at once on starting, stopping or changing gait) toward a point a
/// little ahead of where it should be, at the sender's gait, a gait faster while it trails and
/// slower while ahead ([`motion::foot_plan`]); jumps replayed. Teleported only when far off: to
/// the side, ahead, behind by more than its speed allows, or stuck. Whether it was teleported.
#[allow(clippy::too_many_arguments)]
fn drive_on_foot(g: &mut dyn Game, mc: &MotionConfig, r: &mut Foot, ped: GameRef, t: &PlayerState, cur: Option<[f32; 3]>, now_ms: u64) -> bool {
    let jumping = t.has(flags::JUMPING);
    let jump_edge = mc.jumps && jumping && !r.was_jumping;
    r.was_jumping = jumping;
    let climbing = t.has(flags::CLIMBING);
    let climb_edge = mc.jumps && climbing && !r.was_climbing;
    r.was_climbing = climbing;
    let in_jump = now_ms < r.jump_until_ms;
    let plan = cur.map(|c| motion::foot_plan(mc, t, c));
    let err = cur.map_or(f32::MAX, |c| dist(c, t.pos));
    if let (Some(c), Some(p)) = (cur, plan) {
        ped_trace(now_ms, t, c, &p, r.blend);
    }
    if err > mc.ped_snap {
        r.off_since.get_or_insert(now_ms);
    } else {
        r.off_since = None;
    }
    let stuck = r.off_since.is_some_and(|s| now_ms.saturating_sub(s) > motion::FOOT_STUCK_MS);
    // A jump in the air may stray further before it counts as lost.
    let lost = if in_jump { err > mc.ped_snap * 2.0 } else { plan.is_none_or(|p| p.snap) || stuck };
    if !r.placed || lost {
        g.place_ped(ped, t);
        r.placed = true;
        r.moving = false;
        r.blend = None;
        r.pending = None;
        r.off_since = None;
        r.next_task_ms = 0;
        r.jump_until_ms = 0;
        return true;
    }
    if climb_edge {
        g.ped_climb(ped);
        r.jump_until_ms = now_ms + CLIMB_PLAY_MS;
        r.next_task_ms = 0;
        return false;
    }
    if jump_edge {
        g.ped_jump(ped);
        r.jump_until_ms = now_ms + JUMP_PLAY_MS;
        r.next_task_ms = 0;
        return false;
    }
    if in_jump {
        return false;
    }
    // At another height than its player for a moment (they stand on something): put there.
    if let Some(c) = cur.filter(|_| !r.down) {
        let airborne = jumping || climbing || t.vel[2].abs() > 1.5;
        let ground = ((c[0] - t.pos[0]).powi(2) + (c[1] - t.pos[1]).powi(2)).sqrt();
        if r.height.update(airborne, motion::horizontal_speed(t.vel), (c[2] - t.pos[2]).abs(), ground, now_ms) {
            g.place_ped(ped, t);
            r.moving = false;
            r.blend = None;
            r.pending = None;
            r.next_task_ms = 0;
            return true;
        }
    }
    // Its player stands still and it can't get back to the spot: put there.
    let standing = plan.is_some_and(|p| p.blend.is_none()) && !jumping && !climbing && !r.down;
    if r.stand.update(standing, err, now_ms) {
        g.place_ped(ped, t);
        r.moving = false;
        r.blend = None;
        r.pending = None;
        r.next_task_ms = 0;
        return true;
    }
    let mut blend = plan.and_then(|p| p.blend);
    match (blend, r.blend) {
        (Some(new), Some(old)) if r.moving && new != old => {
            let since = match r.pending {
                // Counted while it keeps asking for a faster (or a slower) gait, whichever.
                Some((p, s)) if (p > old) == (new > old) => s,
                _ => now_ms,
            };
            r.pending = Some((new, since));
            let hold = if new > old { GAIT_UP_MS } else { GAIT_HOLD_MS };
            if now_ms.saturating_sub(since) < hold {
                blend = Some(old);
            } else {
                r.pending = None;
            }
        }
        _ => r.pending = None,
    }
    let moving = blend.is_some();
    if moving == r.moving && blend == r.blend && now_ms < r.next_task_ms {
        return false;
    }
    r.next_task_ms = now_ms + mc.task_interval_ms.max(1);
    match blend {
        Some(b) => g.ped_go(ped, motion::ped_goal(mc, t), b, t),
        // Just stopped, or standing off the spot: walk to exactly where they stand.
        None if r.moving || err > 0.6 => g.ped_go(ped, t.pos, motion::WALK, t),
        // Crouched and still: a timed duck, again before it runs out (a walk task replaces it).
        None if r.crouched && !r.down => {
            if now_ms >= r.duck_next_ms {
                g.ped_crouch(ped, true);
                r.duck_next_ms = now_ms + motion::DUCK_EVERY_MS;
            }
            g.ped_face(ped, t.heading);
        }
        None => g.ped_face(ped, t.heading),
    }
    r.moving = moving;
    r.blend = blend;
    false
}

/// `vehicle_motion = place` (default): a vehicle someone else drives is put where its owner's
/// updates say, every frame, along the interpolation buffer (Rewind Together's prop smoothing:
/// its updates came 112-123 ms apart and placing along a jitter buffer each frame made them
/// glide). Its rotation (with pitch and roll when `vehicle_tilt`), velocity (wheels, sound),
/// steering and engine follow too. Steering by velocity (below) left cars standing still under
/// Larp and teleporting every `vehicle_snap` metres: a slide show (2026-12-08).
fn place_vehicle(g: &mut dyn Game, mc: &MotionConfig, e: &mut NetEnt, entity: GameRef, t: &EntityState, err: f32) {
    hold_in_air(g, mc, e, entity);
    if !e.engine && t.vehicle_known & vehicle_flags::ENGINE == 0 && motion::horizontal_speed(t.vel) > 1.0 {
        g.engine_on(entity);
        e.engine = true;
    }
    let snap = !e.placed || err > mc.vehicle_snap;
    // At rest where its owner's stands: left alone, as the game's own network blender leaves a car
    // whose error is under its thresholds (FiveM raised the rotation one to 0.08 rad, about 4.6
    // degrees, for 20 Hz updates). Placed every frame at rest, a car shook: its suspension settled
    // it and it was put back, frame after frame (2026-12-08).
    let rot = g.entity_rot(entity);
    let yaw_err = rot.map_or(f32::MAX, |r| crate::interp::lerp_angle(0.0, t.rot[2] - r[2], 1.0).abs());
    let still = motion::horizontal_speed(t.vel) < 0.5;
    // Hysteresis: it settles within tighter limits than it leaves.
    let (max_err, max_yaw) = if e.resting { (0.6, 0.08) } else { (0.3, 0.04) };
    if !snap && still && err < max_err && yaw_err < max_yaw {
        if !e.resting {
            g.steer_entity(entity, [0.0; 3], rot.unwrap_or(t.rot), t);
            e.resting = true;
        }
        return;
    }
    e.resting = false;
    if mc.vehicle_steer {
        steer(g, entity, t);
    }
    // Moving: the height is its own (suspension on this game's ground) while near its owner's, so
    // it does not bob between the two.
    let mut at = *t;
    if !snap
        && let Some(c) = g.entity_pos(entity)
        && (c[2] - t.pos[2]).abs() < 0.5
    {
        at.pos[2] = c[2];
    }
    g.drive_entity(entity, &at, snap);
    if mc.vehicle_tilt {
        g.steer_entity(entity, t.vel, t.rot, t);
    }
}

/// Gravity off for a replica up in the air (`vehicle_air_hold`), on again near the ground.
pub(crate) const AIR_OFF_M: f32 = 3.0;
pub(crate) const AIR_ON_M: f32 = 1.5;

/// `vehicle_air_hold`: a replica vehicle in the air and more than [`AIR_OFF_M`] above the ground
/// has its gravity off, so between its owner's updates it keeps the velocity it was given instead
/// of falling and being put back each update (a helicopter was a slide show, 2026-12-09). Its
/// gravity is back on under [`AIR_ON_M`] or when it touches something, so a car on the road or a
/// boat in the water is left to its own physics.
fn hold_in_air(g: &mut dyn Game, mc: &MotionConfig, e: &mut NetEnt, entity: GameRef) {
    if !mc.vehicle_air_hold {
        return;
    }
    let Some((up, h)) = g.in_air(entity) else { return };
    let float = if e.floating { up || h > AIR_ON_M } else { up && h > AIR_OFF_M };
    if float != e.floating {
        g.set_gravity(entity, !float);
        e.floating = float;
    }
}

/// `vehicle_motion = blend` (default): GTA V's blender ([`motion::LinBlend`]) on the owner's newest
/// state. Returns the error (m), whether it was put in place at once, how far it is behind its
/// target along its owner's motion (m, negative ahead), and the share of the velocity set last tick
/// it still had (its brakes, drag or the rotation set slowing it between ticks).
#[allow(clippy::too_many_arguments)]
fn blend_vehicle(g: &mut dyn Game, mc: &MotionConfig, e: &mut NetEnt, entity: GameRef, t: &EntityState, age_ms: i64, cur: Option<[f32; 3]>, now_ms: u64) -> (f32, bool, f32, Option<f32>, Option<f32>) {
    let dt = e.last_drive_ms.map_or(1.0 / 30.0, |l| now_ms.saturating_sub(l).clamp(1, 250) as f32 / 1000.0);
    e.last_drive_ms = Some(now_ms);
    hold_in_air(g, mc, e, entity);
    if !e.engine && t.vehicle_known & vehicle_flags::ENGINE == 0 && motion::horizontal_speed(t.vel) > 1.0 {
        g.engine_on(entity);
        e.engine = true;
    }
    if mc.vehicle_steer {
        steer(g, entity, t);
    }
    let rot = g.entity_rot(entity);
    let Some(c) = cur else {
        g.drive_entity(entity, t, true);
        e.lin = motion::LinBlend::default();
        e.last_set_vel = None;
        return (f32::MAX, true, 0.0, None, None);
    };
    // Its velocity here: measured, unless far from anything plausible (then what was set last, or its owner's).
    let fallback = e.last_set_vel.unwrap_or(t.vel);
    let cur_vel = match g.entity_velocity(entity) {
        Some(v) if (0..3).map(|i| (v[i] - fallback[i]).powi(2)).sum::<f32>() < 15.0 * 15.0 => v,
        _ => fallback,
    };
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let kept = e.last_set_vel.and_then(|s| {
        let l2 = dot(s, s);
        (l2 > 4.0).then(|| dot(cur_vel, s) / l2)
    });
    // The rotation wanted: its owner's, carried along its turn a little; pitch and roll its own unless tilt.
    let age = age_ms as f32 / 1000.0;
    let age_rot = age.clamp(0.0, PREDICT_ROT_MAX_S);
    let mut want = [0, 1, 2].map(|i| crate::interp::lerp_angle(t.rot[i], t.rot[i] + t.ang_vel[i] * age_rot, 1.0));
    if !mc.vehicle_tilt
        && let Some(r) = rot
    {
        want[0] = r[0];
        want[1] = r[1];
    }
    let yaw_off = rot.map(|r| crate::interp::lerp_angle(0.0, t.rot[2] + t.ang_vel[2] * age.clamp(0.0, PREDICT_ROT_MAX_S) - r[2], 1.0));
    let rot_err = rot.map_or(f32::MAX, |r| (0..3).map(|i| crate::interp::lerp_angle(0.0, want[i] - r[i], 1.0).abs()).fold(0.0, f32::max));
    e.lin.update(t.time_ms, t.pos, t.vel, rot_err, cur_vel, now_ms);
    let step = e.lin.step(age, c, cur_vel, dt, now_ms);
    let speed = dot(t.vel, t.vel).sqrt();
    let behind = if speed > 1.0 { dot([step.target[0] - c[0], step.target[1] - c[1], step.target[2] - c[2]], t.vel) / speed } else { 0.0 };
    if !e.placed || step.warp.is_some() || motion::overturned(t, rot) {
        let (p, v) = step.warp.unwrap_or((step.target, t.vel));
        g.drive_entity(entity, &EntityState { pos: p, rot: want, vel: v, ..*t }, true);
        g.move_entity(entity, Some(v), Some(want), t);
        spin(g, mc, entity, t, age_ms);
        e.last_set_vel = Some(v);
        e.lin.blending_rot = false;
        return (step.err, true, behind, kept, yaw_off);
    }
    let r = rot.and_then(|r| e.lin.rotation(want, r, t.ang_vel[2], dot(cur_vel, cur_vel).sqrt(), dt, now_ms));
    car_trace(now_ms, t, want, rot, cur_vel, r, step.target, c);
    // Made up for what it loses by the next tick, so it averages what the blender asked for.
    if let Some(k) = kept.filter(|k| (0.3..=1.3).contains(k)) {
        e.kept_avg = e.kept_avg * 0.8 + k * 0.2;
    }
    let vel = step.vel.map(|v| if dot(v, v) > KEEP_UP_MIN_SPEED * KEEP_UP_MIN_SPEED { v.map(|c| c / e.kept_avg.clamp(KEEP_UP_LEAST, 1.0)) } else { v });
    if vel.is_some() || r.is_some() {
        g.move_entity(entity, vel, r, t);
    }
    spin(g, mc, entity, t, age_ms);
    e.last_set_vel = vel;
    (step.err, false, behind, kept, yaw_off)
}

/// `VIMP_CAR_TRACE=path`: one line per blended-car tick (ms, owner's yaw and yaw rate, wanted yaw, its yaw here,
/// the direction it moves here, the yaw set, speed, distance to target), to see how a replica turns.
#[allow(clippy::too_many_arguments)]
fn car_trace(now_ms: u64, t: &EntityState, want: [f32; 3], rot: Option<[f32; 3]>, vel: [f32; 3], set: Option<[f32; 3]>, target: [f32; 3], cur: [f32; 3]) {
    use std::io::Write;
    static OUT: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let out = OUT.get_or_init(|| {
        let p = std::env::var("VIMP_CAR_TRACE").ok().filter(|p| !p.is_empty())?;
        let mut f = std::fs::File::create(p).ok()?;
        let _ = writeln!(f, "ms,owner_yaw,owner_rate,want_yaw,here_yaw,move_yaw,set_yaw,speed,dist");
        Some(std::sync::Mutex::new(f))
    });
    let Some(m) = out else { return };
    let d = |a: f32| a.to_degrees();
    let move_yaw = if vel[0].hypot(vel[1]) > 0.5 { d((-vel[0]).atan2(vel[1])) } else { f32::NAN };
    let dist = ((target[0] - cur[0]).powi(2) + (target[1] - cur[1]).powi(2) + (target[2] - cur[2]).powi(2)).sqrt();
    if let Ok(mut f) = m.lock() {
        let _ = writeln!(
            f,
            "{now_ms},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{:.2},{:.2}",
            d(t.rot[2]),
            d(t.ang_vel[2]),
            d(want[2]),
            rot.map_or(f32::NAN, |r| d(r[2])),
            move_yaw,
            set.map_or(f32::NAN, |r| d(r[2])),
            vel[0].hypot(vel[1]),
            dist
        );
    }
}

/// `VIMP_PED_TRACE=path`: one line per tick of a remote ped on foot (ms, where it should be and where it
/// is, its player's speed, how far behind along the path and to the side, the gait planned and the
/// one it was last tasked at, whether the plan says teleport), to tune on-foot catch-up.
fn ped_trace(now_ms: u64, t: &PlayerState, cur: [f32; 3], p: &motion::FootPlan, tasked: Option<f32>) {
    use std::io::Write;
    static OUT: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let out = OUT.get_or_init(|| {
        let path = std::env::var("VIMP_PED_TRACE").ok().filter(|p| !p.is_empty())?;
        let mut f = std::fs::File::create(path).ok()?;
        let _ = writeln!(f, "ms,want_x,want_y,want_z,here_x,here_y,here_z,speed,behind,side,plan_gait,tasked_gait,snap");
        Some(std::sync::Mutex::new(f))
    });
    let Some(m) = out else { return };
    if let Ok(mut f) = m.lock() {
        let _ = writeln!(
            f,
            "{now_ms},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{}",
            t.pos[0],
            t.pos[1],
            t.pos[2],
            cur[0],
            cur[1],
            cur[2],
            motion::horizontal_speed(t.vel),
            p.behind,
            p.side,
            p.blend.unwrap_or(0.0),
            tasked.unwrap_or(0.0),
            u8::from(p.snap)
        );
    }
}

/// Below this speed (m/s) a blended car's velocity is set as asked: nothing to make up when parking.
const KEEP_UP_MIN_SPEED: f32 = 2.0;
/// The most a set velocity is raised for what a car loses between ticks (1 / this: +33%).
const KEEP_UP_LEAST: f32 = 0.75;

/// How long after its owner's newest update a replica car is given its owner's turn rate (ms). GTA V's
/// blender applies the clone's angular velocity for 100 ms after each update; ours come every 50 ms
/// and a little late, so a little longer.
const SPIN_MS: i64 = 150;

/// Gives a blended car its owner's turn rate, as GTA V's blender does every frame (CNetBlenderPhysical::
/// UpdateAngularVelocity): the physics then turns it along the curve and the heading ease only corrects
/// what is left. Without it the car kept its heading and slid along its path (2026-12-08). Only the yaw
/// rate unless tilt is synced (pitch and roll are its own suspension's).
/// A replica's front wheels: its owner's steering when the state carries it (written into the
/// game's own steering control), else the steering its turn rate implies (`motion::steer_bias`).
fn steer(g: &mut dyn Game, entity: GameRef, t: &EntityState) {
    // Its pedals too, so its own engine and brakes carry it between ticks (without them it coasted
    // and lost about 5% of its speed a tick, so it fell behind and was put back: stutter).
    if t.vehicle_known & vehicle_flags::PEDALS != 0 {
        g.set_pedals(entity, [f32::from(t.throttle) / 127.0, f32::from(t.brake) / 255.0, if t.handbrake { 1.0 } else { 0.0 }]);
    }
    if t.vehicle_known & vehicle_flags::STEER != 0 && g.set_steering(entity, f32::from(t.steer) / 127.0) {
        return;
    }
    g.steer_wheels(entity, motion::steer_bias(t));
}

fn spin(g: &mut dyn Game, mc: &MotionConfig, entity: GameRef, t: &EntityState, age_ms: i64) {
    if age_ms > SPIN_MS {
        return;
    }
    let w = if mc.vehicle_tilt { t.ang_vel } else { [0.0, 0.0, t.ang_vel[2]] };
    g.spin_entity(entity, w);
}

/// How far ahead a blended car's rotation is carried along its owner's turn (s).
const PREDICT_ROT_MAX_S: f32 = 0.25;

/// `vehicle_motion = steer`: a vehicle someone else drives keeps its physics (gravity, collision,
/// suspension); it gets the sender's velocity plus a capped correction toward where it should
/// be, and its rotation eased toward the sender's (at the same pace whatever the frame rate; the
/// target is extrapolated along the angular velocity between sparse updates). Its wheels are
/// turned to the steering its turn rate implies, and its engine runs. Teleported only when far
/// off, overturned, or stuck off its track.
#[allow(clippy::too_many_arguments)]
fn steer_vehicle(g: &mut dyn Game, mc: &MotionConfig, e: &mut NetEnt, entity: GameRef, t: &EntityState, cur: Option<[f32; 3]>, err: f32, now_ms: u64) {
    let rot = g.entity_rot(entity);
    let dt_ms = e.last_drive_ms.map_or(16, |l| now_ms.saturating_sub(l).clamp(1, 250));
    e.last_drive_ms = Some(now_ms);
    if err > 1.5 {
        e.off_since.get_or_insert(now_ms);
    } else {
        e.off_since = None;
    }
    // Started when it moves, unless its owner's game says whether it runs (vehicle_flags).
    if !e.engine && t.vehicle_known & vehicle_flags::ENGINE == 0 && motion::horizontal_speed(t.vel) > 1.0 {
        g.engine_on(entity);
        e.engine = true;
    }
    if mc.vehicle_steer {
        steer(g, entity, t);
    }
    let stuck = e.off_since.is_some_and(|s| now_ms.saturating_sub(s) > 1500);
    if !e.placed || cur.is_none() || err > mc.vehicle_snap || stuck || motion::overturned(t, rot) {
        g.drive_entity(entity, t, true);
        g.steer_entity(entity, t.vel, t.rot, t);
        e.off_since = None;
        return;
    }
    let vel = motion::vehicle_velocity(mc, t, cur.unwrap_or(t.pos));
    let r = motion::vehicle_rotation_dt(mc, t, rot, dt_ms as f32 / 1000.0);
    g.steer_entity(entity, vel, r, t);
}

/// A point 30 m ahead of a player at chest height (pointing with no aim known).
fn ahead(s: &PlayerState) -> [f32; 3] {
    let d = combat::direction(0.0, s.heading);
    [s.pos[0] + d[0] * 30.0, s.pos[1] + d[1] * 30.0, s.pos[2] + 0.5]
}

/// `text` with IPv4 addresses (and ports) replaced by "the server": chat lines never show one.
fn hide_addresses(text: &str) -> String {
    text.split(' ')
        .map(|w| {
            let core = w.trim_matches(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':')).trim_end_matches(['.', ':']);
            let ip = core.split(':').next().unwrap_or("");
            if !core.is_empty() && ip.parse::<std::net::Ipv4Addr>().is_ok() { w.replace(core, "the server") } else { w.to_string() }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod download_tests {
    use super::*;
    use crate::stub::StubGame;

    /// A file asked for again while an earlier request was on its way: the earlier transfer's
    /// complete copy of the older version (same size, other hash) is let go once, and the new
    /// version that follows completes it. Without `superseded` such a piece ends the session.
    #[test]
    fn a_superseded_download_lets_one_older_copy_go() {
        let new = b"new!".to_vec();
        for superseded in [true, false] {
            let game = Rc::new(RefCell::new(StubGame::new(0, [0.0; 3])));
            let mut c = Client::new(ClientConfig::default(), game, Box::new(NoClientScripts));
            let info = FileInfo { path: "f".into(), size: 4, hash: file_hash(&new) };
            c.downloads.push(Partial { resource: "r".into(), path: "f".into(), info, data: Vec::new(), done: false, requested: true, superseded });
            // The rest of a transfer begun before (no start seen): let go while superseded.
            c.on_chunk("r", "f", 2, 4, b"d!".to_vec());
            if !superseded {
                assert!(matches!(&c.phase, Phase::Failed(w) if w.contains("invalid")), "{:?}", c.phase);
                continue;
            }
            assert!(!matches!(c.phase, Phase::Failed(_)) && c.downloads[0].data.is_empty(), "{:?}", c.phase);
            // A complete copy of the older version: let go once.
            c.on_chunk("r", "f", 0, 4, b"old!".to_vec());
            assert!(!matches!(c.phase, Phase::Failed(_)), "{:?}", c.phase);
            assert!(!c.downloads[0].done && c.downloads[0].data.is_empty() && !c.downloads[0].superseded);
            c.on_chunk("r", "f", 0, 4, new.clone());
            assert!(c.downloads[0].done && c.downloads[0].data == new && !matches!(c.phase, Phase::Failed(_)));
        }
    }
}

#[cfg(test)]
mod hide_tests {
    #[test]
    fn chat_lines_hide_addresses() {
        assert_eq!(super::hide_addresses("no answer from 203.0.113.5:30120."), "no answer from the server.");
        assert_eq!(super::hide_addresses("timed out (10.0.0.2)"), "timed out (the server)");
        assert_eq!(super::hide_addresses("protocol 9 is not 10"), "protocol 9 is not 10");
    }
}

#[cfg(test)]
mod gait_hold_tests {
    use super::*;
    use crate::stub::StubGame;

    /// A climb is replayed once on its rising edge; a copy below its player standing on a car is
    /// put up there; a crouched copy standing still is told to duck again every DUCK_EVERY_MS.
    #[test]
    fn climbs_heights_and_ducks() {
        let mut g = StubGame::new(5, [0.0; 3]);
        let ped = g.player.unwrap();
        let mc = MotionConfig::default();
        let mut r = Foot { placed: true, ..Default::default() };
        let climb = PlayerState { pos: [0.0, 0.0, 0.0], flags: flags::CLIMBING, ..Default::default() };
        drive_on_foot(&mut g, &mc, &mut r, ped, &climb, Some([0.0, 0.0, 0.0]), 0);
        drive_on_foot(&mut g, &mc, &mut r, ped, &climb, Some([0.0, 0.0, 0.0]), 100);
        assert_eq!(g.entities[&ped].climbs, 1, "once per climb");
        // On a car roof 1.3 m up, standing; the copy stays on the ground next to it.
        let roof = PlayerState { pos: [0.0, 0.0, 1.3], ..Default::default() };
        let snaps = g.entities[&ped].snaps;
        let mut now = 2000;
        let mut placed = false;
        while now <= 2500 && !placed {
            placed = drive_on_foot(&mut g, &mc, &mut r, ped, &roof, Some([0.3, 0.0, 0.0]), now);
            now += 50;
        }
        assert!(placed && now > 2400, "put up there after 0.4 s (at {now})");
        assert_eq!(g.entities[&ped].snaps, snaps + 1);
        assert_eq!(g.entities[&ped].pos[2], 1.3);
        // Crouched and still.
        let mut r = Foot { placed: true, crouched: true, ..Default::default() };
        let still = PlayerState { pos: [0.0, 0.0, 0.0], ..Default::default() };
        for t in (0..=4100).step_by(100) {
            drive_on_foot(&mut g, &mc, &mut r, ped, &still, Some([0.0, 0.0, 0.0]), 10_000 + t);
        }
        assert_eq!(g.entities[&ped].ducks, 3, "at 0, 2 and 4 s");
    }

    /// A runner whose copy hovers around the catch-up distance keeps one gait: a change is made
    /// only after it has been wanted for GAIT_HOLD_MS.
    #[test]
    fn gait_changes_only_after_the_hold() {
        let mut g = StubGame::new(5, [0.0; 3]);
        let ped = g.player.unwrap();
        let mc = MotionConfig::default();
        let mut r = Foot::default();
        // Running north at 5 m/s (RUN); the copy alternately 0.5 m and 1.5 m behind.
        let t = PlayerState { pos: [0.0, 10.0, 0.0], vel: [0.0, 5.0, 0.0], ..Default::default() };
        drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 9.5, 0.0]), 0);
        drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 9.5, 0.0]), 10);
        assert_eq!(r.blend, Some(motion::RUN));
        for (i, behind) in [1.5f32, 0.5, 1.5, 0.5, 1.5, 0.5].iter().enumerate() {
            let now = 100 + i as u64 * 50;
            drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 10.0 - behind, 0.0]), now);
            assert_eq!(r.blend, Some(motion::RUN), "flip-flopping at {now} ms changes nothing");
        }
        // Behind for good: sprint once the hold has passed.
        let mut now = 1000;
        while now < 1000 + GAIT_UP_MS {
            drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 8.5, 0.0]), now);
            assert_eq!(r.blend, Some(motion::RUN));
            now += 50;
        }
        drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 8.5, 0.0]), now + 50);
        assert_eq!(r.blend, Some(motion::SPRINT));
        // Slowing again waits the longer hold.
        drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 10.0, 0.0]), now + 100);
        drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 10.0, 0.0]), now + 400);
        assert_eq!(r.blend, Some(motion::SPRINT));
        drive_on_foot(&mut g, &mc, &mut r, ped, &t, Some([0.0, 10.0, 0.0]), now + 100 + GAIT_HOLD_MS);
        assert_eq!(r.blend, Some(motion::RUN));
        let now = now + 100 + GAIT_HOLD_MS;
        // Stopping is at once.
        let stand = PlayerState { pos: [0.0, 10.0, 0.0], ..Default::default() };
        drive_on_foot(&mut g, &mc, &mut r, ped, &stand, Some([0.0, 10.0, 0.0]), now + 100);
        assert_eq!(r.blend, None);
    }
}
