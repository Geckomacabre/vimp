//! The client core: joins a server, downloads and checks its client resources, streams the
//! local player, shows remote players and networked entities through the [`Game`] trait,
//! and runs the UI. Client scripts plug in through [`ClientScripts`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use vimp_net::{Channel, ConnId, Event, Host};
use vimp_proto::joincode::{JoinTarget, parse_join};
use vimp_proto::{
    BagId, ClientMsg, EntityKind, EntityState, FileInfo, PROTOCOL_VERSION, PlayerState, ResourceInfo, SERVER_ID, ServerMsg,
    Value, VehicleDetail, Victim, entity_flags, file_hash, flags, manifest_hash, vehicle_flags,
};

use crate::combat::{self, CombatConfig, HealthTrack};
use crate::population::{self, PopulationConfig, Role};

use crate::game::{Game, GameRef, SpawnStatus, Ticket, valid};
use crate::interp::Buffer;
use crate::motion::{self, JumpDetector, MotionConfig, RemoteMotion};
use crate::ui::{Status, Ui, UiAction};
use crate::world::{ClientWorld, EntityInfo, PlayerInfo, ScriptRequest};
use crate::look::{AppearanceConfig, LookSender, RemoteLook};
use crate::vehicle::{RemoteVehicle, VehicleConfig};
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
            snap_distance: 6.0,
            motion: MotionConfig::default(),
            combat: CombatConfig::default(),
            population: PopulationConfig::default(),
            world: WorldConfig::default(),
            appearance: AppearanceConfig::default(),
            vehicles: VehicleConfig::default(),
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
    was_jumping: bool,
    jump_until_ms: u64,
}

struct Remote {
    buf: Buffer<PlayerState>,
    ped: Slot,
    seated: Option<(u32, i8)>,
    foot: Foot,
    /// Combat: the weapon put in its hand, whether it is shown aiming, its health here.
    weapon: u32,
    aiming: bool,
    health: HealthTrack,
    /// Seated: the next check that it still is.
    next_seat_check_ms: u64,
    /// What the player wears, and the replica dressed in it.
    look: RemoteLook,
}

impl Remote {
    fn new(buf: Buffer<PlayerState>) -> Self {
        Self {
            buf,
            ped: Slot::None,
            seated: None,
            foot: Foot::default(),
            weapon: 0,
            aiming: false,
            health: HealthTrack::default(),
            next_seat_check_ms: 0,
            look: RemoteLook::default(),
        }
    }
}

/// A replayed jump is left alone this long (ms).
const JUMP_PLAY_MS: u64 = 800;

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
}

struct Partial {
    resource: String,
    path: String,
    info: FileInfo,
    data: Vec<u8>,
    done: bool,
}

pub struct Client {
    pub cfg: ClientConfig,
    pub game: SharedGame,
    pub world: CShared,
    pub ui: Ui,
    scripts: Box<dyn ClientScripts>,
    net: Option<Host>,
    conn: ConnId,
    pub phase: Phase,
    server: Option<SocketAddr>,
    started: Instant,
    remotes: BTreeMap<u16, Remote>,
    ents: BTreeMap<u32, NetEnt>,
    /// EntityCreate sent: local id -> the game entity it is for.
    pending_creates: HashMap<u32, GameRef>,
    resources: Vec<ResourceInfo>,
    manifest: [u8; 16],
    downloads: Vec<Partial>,
    last_send_ms: u64,
    shown_menu: Option<String>,
    shown_hud: Option<String>,
    /// Status line for the menu.
    pub status_line: String,
    pub hosting: bool,
    pub join_code: Option<String>,
    rv_sent_ms: u64,
    /// Script spawns waiting to exist: (ticket, kind, model, pos, heading, local id, networked).
    script_spawns: Vec<(Ticket, EntityKind, u64, [f32; 3], f32, u32, bool)>,
    /// The local player's jumps, sent as flags::JUMPING.
    jump: JumpDetector,
    /// Entities other plugins made (VI Menu's spawns), to announce on the next tick.
    external: Vec<(GameRef, EntityKind)>,
    /// Those announced: deleted for everyone when they stop existing here.
    shared: HashSet<GameRef>,
    /// The last shot sent (ms), for the shot rate cap.
    last_shot_ms: Option<u64>,
    /// Population: our role, our game's ambient entities found (by probing), those asked to be
    /// networked, those networked (net id -> entity), the probe cycle and the next selection.
    pub role: Role,
    pop_known: HashMap<GameRef, EntityKind>,
    pop_pending: HashSet<GameRef>,
    pop_live: HashMap<u32, GameRef>,
    probe_cursor: usize,
    next_pop_pass_ms: u64,
    /// The game lists its entities (`Game::ambient_near`): no probing. Tried first; off when it
    /// answers `None`.
    pop_listed: bool,
    /// A follower's own ambient entities listed near it, deleted a few a frame.
    pop_doomed: Vec<(GameRef, EntityKind)>,
    /// Population status for the log every 15 s: own ambient entities deleted (follower), and when
    /// the next line is due.
    pop_deleted: u32,
    next_pop_report_ms: u64,
    /// Arrivals and copy errors per player and entity, for the `vimp: net:` lines.
    pub net_stats: crate::netstats::NetStats,
    next_net_report_ms: u64,
    /// Time and weather: the server's, applied here (or ours, reported).
    pub sync: WorldClient,
    /// Appearance: our look as last sent.
    looks: LookSender,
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
            ents: BTreeMap::new(),
            pending_creates: HashMap::new(),
            resources: Vec::new(),
            manifest: [0; 16],
            downloads: Vec::new(),
            last_send_ms: 0,
            shown_menu: None,
            shown_hud: None,
            status_line: "not connected".into(),
            hosting: false,
            join_code: None,
            rv_sent_ms: 0,
            script_spawns: Vec::new(),
            jump: JumpDetector::default(),
            external: Vec::new(),
            shared: HashSet::new(),
            last_shot_ms: None,
            role: Role::Solo,
            pop_known: HashMap::new(),
            pop_pending: HashSet::new(),
            pop_live: HashMap::new(),
            probe_cursor: 0,
            next_pop_pass_ms: 0,
            pop_listed: true,
            pop_doomed: Vec::new(),
            pop_deleted: 0,
            next_pop_report_ms: 0,
            net_stats: Default::default(),
            next_net_report_ms: 0,
            sync: WorldClient::new(),
            looks: LookSender::default(),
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
                match Host::client("0.0.0.0:0".parse().expect("constant")) {
                    Ok(mut h) => {
                        h.send_oob(rv, format!("rv lookup {code}").as_bytes());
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
        match Host::client(bind.parse().expect("constant")) {
            Ok(mut h) => {
                self.conn = h.connect(addr, Instant::now());
                self.net = Some(h);
                self.server = Some(addr);
                self.phase = Phase::Connecting;
                self.set_status(format!("connecting to {addr}..."));
            }
            Err(e) => self.fail(&format!("no socket: {e}")),
        }
    }

    fn connect_with(&mut self, mut h: Host, addr: SocketAddr) {
        for _ in 0..5 {
            h.send_punch(addr);
        }
        self.conn = h.connect(addr, Instant::now());
        self.net = Some(h);
        self.server = Some(addr);
        self.phase = Phase::Connecting;
        self.set_status(format!("connecting to {addr}..."));
    }

    fn fail(&mut self, why: &str) {
        self.set_status(why.to_string());
        self.phase = Phase::Failed(why.to_string());
    }

    /// Leaves the server: scripts stop, replicas go.
    pub fn disconnect(&mut self, reason: &str) {
        if let Some(mut h) = self.net.take() {
            if h.is_connected(self.conn) {
                h.send(self.conn, Channel::Reliable, &ClientMsg::Bye.encode());
                h.flush(Instant::now());
                h.disconnect(self.conn, reason);
            }
        }
        self.teardown();
        if self.phase != Phase::Idle {
            self.set_status(format!("disconnected ({reason})"));
        }
        self.phase = Phase::Idle;
    }

    fn teardown(&mut self) {
        if self.phase == Phase::Ready {
            self.scripts.stop_all(&self.world);
        }
        let mut doomed = Vec::new();
        for r in self.remotes.values() {
            if let Slot::Live { entity, ours: true, .. } = r.ped {
                doomed.push(entity);
            }
        }
        for e in self.ents.values() {
            if let Slot::Live { entity, ours: true, .. } = e.slot {
                doomed.push(entity);
            }
        }
        {
            let mut g = self.game.borrow_mut();
            for d in &doomed {
                g.delete(*d);
            }
        }
        self.remotes.clear();
        self.ents.clear();
        self.pending_creates.clear();
        self.external.clear();
        self.shared.clear();
        self.downloads.clear();
        self.role = Role::Solo;
        {
            let mut g = self.game.borrow_mut();
            self.sync.reset(&mut *g);
        }
        self.looks.reset();
        self.pop_known.clear();
        self.pop_pending.clear();
        self.pop_live.clear();
        let mut w = self.world.borrow_mut();
        let log = std::mem::take(&mut w.log);
        *w = ClientWorld { log, ..Default::default() };
    }

    fn send(&mut self, ch: Channel, m: &ClientMsg) {
        if let Some(h) = self.net.as_mut() {
            h.send(self.conn, ch, &m.encode());
        }
    }

    /// A key change from the game.
    pub fn key(&mut self, vk: u32, down: bool, shift: bool) -> Option<UiAction> {
        if self.scripts.wants_focus() && self.scripts.key(&self.world, vk, down, shift) {
            return None;
        }
        let action = self.ui.key(vk, down, shift)?;
        match &action {
            UiAction::Join(text) => {
                let t = text.clone();
                self.join(&t);
            }
            UiAction::Disconnect => self.disconnect("left"),
            UiAction::Chat(text) => self.chat(text),
            // Host / StopHosting are the embedder's (vimp.asi starts the server).
            UiAction::Host | UiAction::StopHosting => return Some(action),
        }
        Some(action)
    }

    /// What the user typed in chat: `/command` (client commands first) or a message.
    pub fn chat(&mut self, text: &str) {
        if self.phase != Phase::Ready {
            let now = self.now_ms();
            self.ui.add_chat("vimp", "not connected (F7 opens the menu)", 0xFF8080, now);
            return;
        }
        if let Some(cmd) = text.strip_prefix('/') {
            if self.scripts.command(&self.world, cmd) {
                return;
            }
            self.send(Channel::Reliable, &ClientMsg::Command { line: cmd.to_string() });
        } else {
            self.send(Channel::Reliable, &ClientMsg::Chat { text: text.to_string() });
        }
    }

    /// One client frame (call once per game tick).
    pub fn tick(&mut self) {
        let now_ms = self.now_ms();
        self.world.borrow_mut().now_ms = now_ms;
        self.pump(now_ms);
        if self.phase == Phase::Ready {
            self.local(now_ms);
            self.world_sync(now_ms);
            self.externals();
            self.scripts.tick(&self.world, now_ms);
            self.requests();
            self.remote_players(now_ms);
            self.net_entities(now_ms);
            self.population(now_ms);
            self.net_report(now_ms);
            let out = std::mem::take(&mut self.world.borrow_mut().out);
            for m in out {
                let ch = match m {
                    ClientMsg::EntityStates(_) => Channel::Unreliable,
                    _ => Channel::Reliable,
                };
                self.send(ch, &m);
            }
        }
        let chat = std::mem::take(&mut self.world.borrow_mut().chat);
        for (a, t, rgb) in chat {
            self.ui.add_chat(&a, &t, rgb, now_ms);
        }
        let log = std::mem::take(&mut self.world.borrow_mut().log);
        for l in log {
            self.log(&l);
        }
        self.draw(now_ms);
        if let Some(h) = self.net.as_mut() {
            h.flush(Instant::now());
        }
    }

    fn pump(&mut self, now_ms: u64) {
        let Some(mut h) = self.net.take() else { return };
        h.update(Instant::now());
        let mut msgs = Vec::new();
        let mut dropped = None;
        let mut connected = false;
        let mut oob = Vec::new();
        while let Some(ev) = h.poll() {
            match ev {
                Event::Connected(..) => connected = true,
                Event::Disconnected(_, r) => dropped = Some(r),
                Event::Message(_, _, data) => msgs.push(data),
                Event::Oob(from, data) => oob.push((from, data)),
            }
        }
        self.net = Some(h);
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
        }
    }

    fn on_oob(&mut self, _from: SocketAddr, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let Phase::LookingUp { code, .. } = &self.phase else { return };
        let code = code.clone();
        match vimp_net::punch::parse_reply(&text) {
            Some(vimp_net::punch::RvReply::Found { host, .. }) => {
                if let Some(h) = self.net.take() {
                    self.connect_with(h, host);
                }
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
                self.phase = Phase::Ready;
                let name = self.world.borrow().server_name.clone();
                self.set_status(format!("playing on {name}"));
                let loaded = self.loaded_resources();
                self.downloads.clear();
                let priority = if self.cfg.population.enabled { self.cfg.population.priority } else { 0 };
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
                    // Not the vehicle we sit in, even if the server lets it go.
                    let mine = self.world.borrow().local.and_then(|l| l.vehicle).is_some_and(|v| v.entity == entity);
                    if !mine {
                        self.game.borrow_mut().delete(entity);
                    }
                    self.world.borrow_mut().handles.forget(entity);
                }
                self.world.borrow_mut().entities.remove(&net_id);
                self.world.borrow_mut().bags.remove(&BagId::Entity(net_id));
            }
            ServerMsg::EntityOwner { net_id, owner } => {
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
                }
                if let Some(e) = self.world.borrow_mut().entities.get_mut(&net_id) {
                    e.owner = owner;
                }
            }
            ServerMsg::EntityStates(states) => {
                for (id, s) in states {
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
            ServerMsg::Look { player, model, items } => {
                if let Some(r) = self.remotes.get_mut(&player) {
                    r.look.set(model, items);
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
                    self.request_files(&info);
                }
            }
            ServerMsg::ResourceStop { name } => {
                self.resources.retain(|r| r.name != name);
                self.scripts.resource_stopped(&self.world, &name);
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
            self.request_files(r);
        }
        self.check_downloads();
    }

    fn request_files(&mut self, r: &ResourceInfo) {
        for f in &r.files {
            let cached = self.cache_path(&f.hash).and_then(|p| std::fs::read(p).ok()).filter(|d| file_hash(d) == f.hash);
            let done = cached.is_some();
            self.downloads.retain(|d| !(d.resource == r.name && d.path == f.path));
            self.downloads.push(Partial { resource: r.name.clone(), path: f.path.clone(), info: f.clone(), data: cached.unwrap_or_default(), done });
            if !done {
                self.send(Channel::Reliable, &ClientMsg::RequestFile { resource: r.name.clone(), path: f.path.clone() });
            }
        }
        if self.phase == Phase::Ready {
            self.check_downloads();
        }
    }

    fn on_chunk(&mut self, resource: &str, path: &str, offset: u32, total: u32, data: Vec<u8>) {
        let Some(i) = self.downloads.iter().position(|d| d.resource == resource && d.path == path && !d.done) else { return };
        if total == 0 && data.is_empty() && self.downloads[i].info.size != 0 {
            self.disconnect("download failed");
            self.fail(&format!("the server could not send {resource}/{path}"));
            return;
        }
        let d = &mut self.downloads[i];
        if offset as usize != d.data.len() || total != d.info.size {
            d.data.clear();
            return;
        }
        d.data.extend_from_slice(&data);
        if d.data.len() >= total as usize {
            d.done = true;
            if file_hash(&d.data) != d.info.hash {
                let what = format!("{resource}/{path}");
                self.disconnect("download failed");
                self.fail(&format!("{what} arrived damaged (hash)"));
                return;
            }
            let hash = d.info.hash;
            let data = d.data.clone();
            if let Some(p) = self.cache_path(&hash) {
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(p, data);
            }
        }
        self.check_downloads();
    }

    fn check_downloads(&mut self) {
        if !self.downloads.iter().all(|d| d.done) {
            let done = self.downloads.iter().filter(|d| d.done).count();
            self.status_line = format!("downloading resources {done} / {}", self.downloads.len());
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
            self.send(Channel::Reliable, &ClientMsg::ResourcesReady { manifest });
            self.set_status("resources ready; entering...");
        } else if self.phase == Phase::Ready {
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
        let mut state = local.state;
        state.vehicle = 0;
        if self.cfg.combat.combat {
            self.shots_out(&state, now_ms);
        } else {
            state.weapon = 0;
            state.aim = [0.0; 3];
            state.flags &= !(flags::AIMING | flags::SHOOTING);
        }
        // Jumps from the motion (IS_PED_JUMPING does not read true on this build).
        if self.jump.update(&self.cfg.motion, state.vel, local.vehicle.is_some(), now_ms) {
            state.flags |= flags::JUMPING;
        }
        if let Some(v) = local.vehicle {
            let known = self.world.borrow().net_id_of(v.entity);
            match known {
                Some(net) => {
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
        {
            // Others' positions: entities far from everyone are sent less often.
            let others: Vec<[f32; 3]> = {
                let w = self.world.borrow();
                w.players.iter().filter(|(id, _)| **id != me).filter_map(|(_, p)| p.state.map(|s| s.pos)).collect()
            };
            let my_vehicle = local.vehicle.map(|v| v.entity);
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
                let Some(mut s) = g.entity_state(entity) else { continue };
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
                if self.cfg.population.enabled && Some(entity) != my_vehicle {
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
                    if now_ms >= e.next_detail_ms && detail_budget > 0 {
                        detail_budget -= 1;
                        e.next_detail_ms = now_ms + vc.interval_ms.max(100);
                        if let Some(d) = g.vehicle_detail(entity) {
                            details.push((*id, d));
                        }
                    }
                }
                s.time_ms = now_ms as u32;
                states.push((*id, s));
            }
        }
        for (net_id, entity) in gone {
            self.send(Channel::Reliable, &ClientMsg::EntityDelete { net_id });
            self.ents.remove(&net_id);
            self.shared.remove(&entity);
            let mut w = self.world.borrow_mut();
            w.entities.remove(&net_id);
            w.handles.forget(entity);
        }
        for chunk in states.chunks(20) {
            self.send(Channel::Unreliable, &ClientMsg::EntityStates(chunk.to_vec()));
        }
        // Sent again every interval: a lost one is made good by the next.
        for chunk in details.chunks(16) {
            self.send(Channel::Unreliable, &ClientMsg::VehicleDetails(chunk.to_vec()));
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
        let (my_ped, my_vehicle, my_weapon) = self.world.borrow().local.map_or(([0, 0], None, 0), |l| (l.ped, l.vehicle.map(|v| v.entity), l.state.weapon));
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
                        // A new replica: dressed again.
                        r.look.forget_replica();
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
                    if model != target.model && target.model != 0 || !g.exists(entity) {
                        g.delete(entity);
                        r.ped = Slot::None;
                        r.seated = None;
                        r.weapon = 0;
                        continue;
                    }
                    r.look.dress(&mut *g, &self.cfg.appearance, entity, model);
                    let dead = target.has(flags::DEAD);
                    if cc.combat || cc.friendly_fire {
                        let out = r.health.update(&mut *g, &cc, entity, my_ped, my_vehicle, i32::from(target.health), dead, now_ms);
                        if let Some(a) = out.damage {
                            damage.push(ClientMsg::Damage { victim: Victim::Player(id), amount: a, weapon: my_weapon });
                        }
                        if out.respawn {
                            // Died here (our bullets, the game's), alive at its player's: remade.
                            g.delete(entity);
                            r.ped = Slot::None;
                            r.seated = None;
                            r.weapon = 0;
                            r.aiming = false;
                            continue;
                        }
                    }
                    // In a vehicle: seated in its replica (when it exists here).
                    let want = (target.vehicle != 0).then_some((target.vehicle, target.seat));
                    if want != r.seated {
                        let veh = want.and_then(|(v, _)| self.ents.get(&v)).and_then(|e| match e.slot {
                            Slot::Live { entity, .. } => Some(entity),
                            _ => None,
                        });
                        match (want, veh) {
                            (Some((_, seat)), Some(v)) => {
                                g.seat_ped(entity, Some(v), seat);
                                r.seated = want;
                            }
                            (None, _) => {
                                g.seat_ped(entity, None, 0);
                                r.seated = None;
                                r.foot.placed = false;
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
                    if r.seated.is_none() && !dead {
                        let err = g.entity_pos(entity).map_or(f32::MAX, |p| dist(p, target.pos));
                        let snapped = !r.foot.placed || err > if mc.remote_motion == RemoteMotion::Tasks { mc.ped_snap } else { snap };
                        self.net_stats.players.entry(id).or_default().placed(err, snapped);
                        match mc.remote_motion {
                            RemoteMotion::Place => {
                                let snap_now = !r.foot.placed || err > snap;
                                g.drive_ped(entity, &target, snap_now);
                                r.foot.placed = true;
                            }
                            RemoteMotion::Tasks => drive_on_foot(&mut *g, &mc, &mut r.foot, entity, &target, err, now_ms),
                        }
                    }
                    if cc.combat && !dead {
                        if target.weapon != r.weapon {
                            g.ped_weapon(entity, target.weapon);
                            r.weapon = target.weapon;
                        }
                        let aiming = r.seated.is_none() && target.has(flags::AIMING | flags::SHOOTING) && target.aim != [0.0; 3];
                        if aiming {
                            g.ped_aim(entity, Some(target.aim), combat::heading_to(target.pos, target.aim));
                        } else if r.aiming {
                            g.ped_aim(entity, None, target.heading);
                        }
                        r.aiming = aiming;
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
        let to = if s.aim == [0.0; 3] {
            // No aim point: straight ahead along the heading.
            let d = combat::direction(0.0, s.heading);
            [s.pos[0] + d[0] * 30.0, s.pos[1] + d[1] * 30.0, s.pos[2] + 0.5]
        } else {
            s.aim
        };
        let from = combat::muzzle(s.pos, to);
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
        let mut g = self.game.borrow_mut();
        match ped {
            Some(p) => {
                let at = g.entity_pos(p).map_or(from, |q| combat::muzzle(q, to));
                g.fire_shot(p, at, to, weapon);
            }
            None => g.fire_shot([0, 0], from, to, weapon),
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
        let fatal = {
            let mut g = self.game.borrow_mut();
            g.apply_damage(e, kind, i32::from(amount), by, weapon);
            g.is_dead(e)
        };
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

    // ---- networked entities

    fn net_entities(&mut self, now_ms: u64) {
        let me = self.world.borrow().me;
        let mc = self.cfg.motion;
        let cc = self.cfg.combat;
        let pc = self.cfg.population;
        let vc = self.cfg.vehicles;
        let (my_ped, my_vehicle, my_weapon, my_pos) =
            self.world.borrow().local.map_or(([0, 0], None, 0, None), |l| (l.ped, l.vehicle.map(|v| v.entity), l.state.weapon, Some(l.state.pos)));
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
                        // A new replica: its vehicle detail is applied whole.
                        e.vehicle.forget_replica();
                        e.guarded = e.kind == EntityKind::Vehicle && e.owner != me;
                        if e.guarded {
                            g.guard_replica(r, true);
                        }
                        drop(g);
                        if let Some(info) = self.world.borrow_mut().entities.get_mut(&id) {
                            info.game = Some(r);
                        }
                        continue;
                    }
                    SpawnStatus::Failed(_) => e.slot = Slot::Retry { at_ms: now_ms + 3000 },
                },
                Slot::Live { entity, ours, .. } => {
                    if e.owner == me {
                        if e.guarded {
                            g.guard_replica(entity, false);
                            e.guarded = false;
                        }
                        continue;
                    }
                    if !e.guarded && e.kind == EntityKind::Vehicle && ours {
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
                        let out = e.health.update(&mut *g, &cc, entity, my_ped, my_vehicle, i32::from(target.health), target.has(entity_flags::DEAD), now_ms);
                        if let Some(a) = out.damage {
                            damage.push(ClientMsg::Damage { victim: Victim::Entity(id), amount: a, weapon: my_weapon });
                        }
                        if out.respawn && my_vehicle != Some(entity) {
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
                        if target.has(entity_flags::DEAD) {
                            // A wreck or a body: left where it fell.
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
                        let ps = PlayerState { time_ms: target.time_ms, pos: target.pos, heading: target.rot[2], vel: target.vel, ..Default::default() };
                        let err = g.entity_pos(entity).map_or(f32::MAX, |p| dist(p, target.pos));
                        match mc.remote_motion {
                            RemoteMotion::Tasks => drive_on_foot(&mut *g, &mc, &mut e.foot, entity, &ps, err, now_ms),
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
                "vimp: population status: {:?}, listing {}, networked here {}, others' copies shown {}, own ambient deleted {}",
                self.role,
                if self.pop_listed { "yes" } else { "no (sampling)" },
                self.pop_live.len(),
                replicas,
                self.pop_deleted
            );
            self.log(&line);
        }
        match self.role.clone() {
            Role::Solo => {}
            Role::Follower(_) => {
                self.game.borrow_mut().suppress_population();
                if pc.cleanup && self.pop_listed {
                    // The game lists its entities: those near us are listed each pass and go a few
                    // a frame.
                    if now_ms >= self.next_pop_pass_ms {
                        self.next_pop_pass_ms = now_ms + 250;
                        match self.list_ambient(&[local.state.pos], pc.radius) {
                            Some(found) => self.pop_doomed = found,
                            None => {
                                self.pop_listed = false;
                                self.pop_doomed.clear();
                            }
                        }
                    }
                    let mine: HashSet<GameRef> = self.game_refs();
                    let mut g = self.game.borrow_mut();
                    for _ in 0..pc.probes_per_frame {
                        let Some((e, kind)) = self.pop_doomed.pop() else { break };
                        if mine.contains(&e) || e == local.ped || local.vehicle.is_some_and(|v| v.entity == e) || !g.exists(e) {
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
                    // Our game's own ambient peds and cars near us go: what we see is the host's.
                    let mine: HashSet<GameRef> = self.game_refs();
                    for _ in 0..pc.probes_per_frame {
                        let (off, r) = population::probe(self.probe_cursor);
                        self.probe_cursor = self.probe_cursor.wrapping_add(1);
                        let at = [local.state.pos[0] + off[0], local.state.pos[1] + off[1], local.state.pos[2]];
                        let kind = if self.probe_cursor % 2 == 0 { EntityKind::Ped } else { EntityKind::Vehicle };
                        let mut g = self.game.borrow_mut();
                        if let Some(e) = g.closest_ambient(kind, at, r)
                            && !mine.contains(&e)
                            && e != local.ped
                            && local.vehicle.is_none_or(|v| v.entity != e)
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
                    followers.iter().filter_map(|f| w.players.get(f).and_then(|p| p.state).map(|s| s.pos)).collect()
                };
                if centres.is_empty() {
                    return;
                }
                // Find: a few probes a frame around the followers, unless the game lists its
                // entities (then on the pass below).
                let mine: HashSet<GameRef> = self.game_refs();
                let probes = if self.pop_listed { 0 } else { pc.probes_per_frame };
                for _ in 0..probes {
                    let i = self.probe_cursor;
                    self.probe_cursor = self.probe_cursor.wrapping_add(1);
                    let c = centres[(i / population::probe_count()) % centres.len()];
                    let (off, r) = population::probe(i);
                    let at = [c[0] + off[0], c[1] + off[1], c[2]];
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
                if now_ms < self.next_pop_pass_ms {
                    return;
                }
                self.next_pop_pass_ms = now_ms + 250;
                match self.list_ambient(&centres, pc.radius) {
                    Some(found) => {
                        self.pop_listed = true;
                        for (e, kind) in found {
                            if !mine.contains(&e) && e != local.ped && local.vehicle.is_none_or(|v| v.entity != e) {
                                self.pop_known.insert(e, kind);
                            }
                        }
                    }
                    None => self.pop_listed = false,
                }
                self.select_population(&centres, &local);
            }
        }
    }

    /// The game's ambient peds and vehicles within `radius` m of `centres`, when it can list them
    /// (`None`: it cannot now; population is sampled instead).
    fn list_ambient(&mut self, centres: &[[f32; 3]], radius: f32) -> Option<Vec<(GameRef, EntityKind)>> {
        let mut g = self.game.borrow_mut();
        let mut found: Vec<(GameRef, EntityKind)> = Vec::new();
        for kind in [EntityKind::Vehicle, EntityKind::Ped] {
            found.extend(g.ambient_near(kind, centres, radius)?.into_iter().map(|e| (e, kind)));
        }
        Some(found)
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
                if d > pc.radius * 1.5 && !live.contains_key(&e) {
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
        let chosen_vehicles = population::choose(vehicles, pc.radius, pc.max_vehicles);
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
        for p in population::choose(peds, pc.radius, pc.max_peds) {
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
            budget -= 1;
        }
    }

    // ---- UI

    pub fn status(&self) -> Status {
        let w = self.world.borrow();
        let mut players: Vec<(u16, String, u32)> = w.players.iter().map(|(id, p)| (*id, p.name.clone(), 0)).collect();
        if let Some(h) = self.net.as_ref()
            && let Some(s) = h.stats(self.conn)
            && let Some(me) = players.iter_mut().find(|p| p.0 == w.me)
        {
            me.2 = s.rtt_ms as u32;
        }
        Status {
            line: self.status_line.clone(),
            hosting: self.hosting,
            connected: self.phase == Phase::Ready,
            join_code: self.join_code.clone(),
            players,
        }
    }

    fn draw(&mut self, now_ms: u64) {
        self.ui.nui_focus = self.scripts.wants_focus();
        let page = self.scripts.page();
        let menu = if self.ui.menu_open() { self.ui.menu_text(&self.status()) } else { page };
        let hud = self.ui.hud_text(now_ms);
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

    pub fn me(&self) -> u16 {
        if self.phase == Phase::Ready { self.world.borrow().me } else { SERVER_ID }
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    motion::dist(a, b)
}

/// `remote_motion = tasks`: a remote player on foot, moved by the game's locomotion. Re-tasked
/// every `task_interval_ms` (and at once on starting or stopping) toward a point a little ahead
/// of where it should be, at the sender's gait; jumps replayed; teleported only when far off.
#[allow(clippy::too_many_arguments)]
fn drive_on_foot(g: &mut dyn Game, mc: &MotionConfig, r: &mut Foot, ped: GameRef, t: &PlayerState, err: f32, now_ms: u64) {
    let jumping = t.has(flags::JUMPING);
    let jump_edge = mc.jumps && jumping && !r.was_jumping;
    r.was_jumping = jumping;
    let in_jump = now_ms < r.jump_until_ms;
    // A jump in the air may stray further before it counts as lost.
    let limit = if in_jump { mc.ped_snap * 2.0 } else { mc.ped_snap };
    if !r.placed || err > limit {
        g.place_ped(ped, t);
        r.placed = true;
        r.moving = false;
        r.next_task_ms = 0;
        r.jump_until_ms = 0;
        return;
    }
    if jump_edge {
        g.ped_jump(ped);
        r.jump_until_ms = now_ms + JUMP_PLAY_MS;
        r.next_task_ms = 0;
        return;
    }
    if in_jump {
        return;
    }
    let blend = motion::gait(mc, t);
    let moving = blend.is_some();
    if moving == r.moving && now_ms < r.next_task_ms {
        return;
    }
    r.next_task_ms = now_ms + mc.task_interval_ms.max(1);
    match blend {
        Some(b) => g.ped_go(ped, motion::ped_goal(mc, t), b, t),
        // Just stopped, or standing off the spot: walk to exactly where they stand.
        None if r.moving || err > 0.6 => g.ped_go(ped, t.pos, motion::WALK, t),
        None => g.ped_face(ped, t.heading),
    }
    r.moving = moving;
}

/// `vehicle_motion = place` (default): a vehicle someone else drives is put where its owner's
/// updates say, every frame, along the interpolation buffer (Rewind Together's prop smoothing:
/// its updates came 112-123 ms apart and placing along a jitter buffer each frame made them
/// glide). Its rotation (with pitch and roll when `vehicle_tilt`), velocity (wheels, sound),
/// steering and engine follow too. Steering by velocity (below) left cars standing still under
/// Larp and teleporting every `vehicle_snap` metres: a slide show (2026-12-08).
fn place_vehicle(g: &mut dyn Game, mc: &MotionConfig, e: &mut NetEnt, entity: GameRef, t: &EntityState, err: f32) {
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
        g.steer_wheels(entity, motion::steer_bias(t));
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
        g.steer_wheels(entity, motion::steer_bias(t));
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
