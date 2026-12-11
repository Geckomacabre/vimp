//! The server core: connections, the join handshake, snapshots, events, state bags,
//! entities and their owners. Scripts (resources) plug in through [`Scripts`].

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use vimp_net::{Channel, ConnId, Event, Host};
use vimp_proto::{
    BagId, ClientMsg, EntityKind, PROTOCOL_VERSION, ResourceInfo, SERVER_ID, ServerMsg, Value, Victim, manifest_hash,
    msg::CHUNK,
};

use crate::world::{Lane, Phase, Player, Target, World};

pub type Shared = Rc<RefCell<World>>;

/// What scripts say about a connecting player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Reject(String),
    /// Deferred: ask again with [`Scripts::poll_connecting`].
    Wait,
}

/// The resource side of the server (vimp-script's runtime implements it; tests may use
/// [`NoScripts`]). Every call gets the shared world; none may keep a borrow of it.
pub trait Scripts {
    fn connecting(&mut self, _w: &Shared, _id: u16, _name: &str, _endpoint: &str) -> Verdict {
        Verdict::Allow
    }
    fn poll_connecting(&mut self, _w: &Shared, _id: u16) -> Verdict {
        Verdict::Allow
    }
    fn joined(&mut self, _w: &Shared, _id: u16) {}
    fn dropped(&mut self, _w: &Shared, _id: u16, _reason: &str) {}
    fn net_event(&mut self, _w: &Shared, _source: u16, _name: &str, _payload: &[u8]) {}
    /// A command line from a player (`source`) or the console (`0`); true if handled.
    fn command(&mut self, _w: &Shared, _source: u16, _line: &str) -> bool {
        false
    }
    /// A chat line; true if a script cancelled it (it is then not broadcast).
    fn chat(&mut self, _w: &Shared, _source: u16, _author: &str, _text: &str) -> bool {
        false
    }
    /// Pending state bag changes are in `w.bag_changes`.
    fn tick(&mut self, _w: &Shared, _now_ms: u64) {}
    fn client_resources(&self) -> Vec<ResourceInfo> {
        Vec::new()
    }
    fn client_file(&self, _resource: &str, _path: &str) -> Option<Vec<u8>> {
        None
    }
    /// Has the scripts' client resource set changed (start/stop/restart)? Taken once.
    fn take_resource_changes(&mut self) -> Vec<ServerMsg> {
        Vec::new()
    }
}

pub struct NoScripts;
impl Scripts for NoScripts {}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub endpoint: SocketAddr,
    pub hostname: String,
    pub max_clients: u16,
    pub password: String,
    /// Snapshot rate (Hz).
    pub send_rate: u32,
    /// Ownership range (m).
    pub owner_range: f32,
    /// Most entities one client may create.
    pub max_entities_per_player: u32,
    /// Players further than this from a shooter do not get its shots (m).
    pub combat_range: f32,
    /// Damage between players (and to entities others own) is passed on (`sv_friendlyFire`).
    pub friendly_fire: bool,
    /// A chat line when a player dies, naming who killed them (`sv_deathMessages`).
    pub death_messages: bool,
    /// Population sync (`sv_population`): players this near share one game's ambient peds and
    /// traffic (`sv_populationRange`, m).
    pub population: bool,
    pub population_range: f32,
    /// Every player's state is written to this file ten times a second (`sv_record <file>`; see
    /// `vimp_proto::recording`), for `vimp-ghost --replay`.
    pub record: Option<std::path::PathBuf>,
    /// Most population entities one client may share at once.
    pub max_population_per_player: u32,
    /// Time and weather sync (`sv_worldSync host|server|off`).
    pub world_mode: crate::worldsync::WorldMode,
    /// The weather and clock to start with (`sv_weather`, `sv_time`; 0 / None: the source's or
    /// noon sunny), whether the clock stands still (`sv_freezeTime`).
    pub world_weather: u32,
    pub world_time: Option<(u8, u8)>,
    pub world_freeze: bool,
    /// `sv_clockMsPerMinute` (`server` mode) and `sv_weatherTransition` (s).
    pub clock_ms_per_minute: u32,
    pub weather_transition: f32,
    /// What the server browser shows besides the name (`sv_projectDesc`, `sets tags`,
    /// `sets gametype`, `sv_icon`, `sets banner_detail`); empty: not sent (a `sets` convar of
    /// the same name set later is used then).
    pub description: String,
    pub tags: Vec<String>,
    pub gametype: String,
    pub icon: String,
    pub banner: String,
    /// The players' language for the master list (`sets locale "en-US"`), empty if not set.
    pub locale: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            endpoint: "0.0.0.0:30120".parse().expect("constant"),
            hostname: "vimp server".into(),
            max_clients: 32,
            password: String::new(),
            send_rate: 20,
            owner_range: 400.0,
            max_entities_per_player: 64,
            combat_range: 350.0,
            friendly_fire: true,
            death_messages: true,
            population: true,
            population_range: 85.0,
            record: None,
            max_population_per_player: 96,
            world_mode: crate::worldsync::WorldMode::Host,
            world_weather: 0,
            world_time: None,
            world_freeze: false,
            clock_ms_per_minute: 2000,
            weather_transition: 15.0,
            description: String::new(),
            tags: Vec::new(),
            gametype: String::new(),
            icon: String::new(),
            banner: String::new(),
            locale: String::new(),
        }
    }
}

// Limit both the work per peer in a frame and the backlog competing with gameplay traffic.
const DOWNLOAD_CHUNKS_PER_TICK: usize = 8;
const DOWNLOAD_QUEUE_BYTES: usize = 256 * 1024;

struct FileTransfer {
    resource: String,
    path: String,
    data: Option<Vec<u8>>,
    /// The advertised hash of the version `data` was read for.
    hash: Option<[u8; 16]>,
    offset: usize,
}

pub struct Server {
    pub net: Host,
    pub world: Shared,
    pub cfg: ServerConfig,
    scripts: Box<dyn Scripts>,
    conn_player: HashMap<ConnId, u16>,
    /// Entity states dropped because their sender does not own them, by entity (for the log).
    dropped_states: HashMap<u32, u32>,
    next_player: u16,
    started: Instant,
    last_snapshot: Instant,
    last_owner_pass: Instant,
    resources: Vec<ResourceInfo>,
    downloads: HashMap<u16, VecDeque<FileTransfer>>,
    manifest: [u8; 16],
    /// Players waiting on deferrals: (id, since).
    deferred: Vec<(u16, Instant)>,
    pub rcon_password: String,
    /// A rendezvous service to register with (room code, hole punching).
    pub rendezvous: Option<SocketAddr>,
    /// The room code the service gave.
    pub room_code: Option<String>,
    /// Also on the service's public server list (`sv_public 1`).
    pub public: bool,
    rv_secret: String,
    rv_sent: Option<Instant>,
    /// The master list this server is on (`sv_licenseKey`): its address and the heartbeat thread.
    master: Option<(String, crate::master::Lister)>,
    /// The open recording, when it started (server ms) and the last pass.
    recording: Option<(std::io::BufWriter<std::fs::File>, u64, u64)>,
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Cleans a player name: no control characters, trimmed, 1..=32 characters.
pub fn clean_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control()).take(32).collect();
    let n = n.trim();
    if n.is_empty() { "player".into() } else { n.to_string() }
}

impl Server {
    pub fn new(cfg: ServerConfig, scripts: Box<dyn Scripts>) -> std::io::Result<Self> {
        let net = Host::server(cfg.endpoint, usize::from(cfg.max_clients) + 8)?;
        let world = Rc::new(RefCell::new(World::new(&cfg.hostname, cfg.max_clients)));
        world.borrow_mut().sync = Self::world_sync_of(&cfg);
        let now = Instant::now();
        let mut s = Self {
            net,
            world,
            cfg,
            scripts,
            conn_player: HashMap::new(),
            dropped_states: HashMap::new(),
            next_player: 1,
            started: now,
            last_snapshot: now,
            last_owner_pass: now,
            resources: Vec::new(),
            downloads: HashMap::new(),
            manifest: [0; 16],
            deferred: Vec::new(),
            rcon_password: String::new(),
            rendezvous: None,
            room_code: None,
            public: false,
            rv_secret: {
                let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
                format!("{:016x}", (t as u64) ^ (u64::from(std::process::id()) << 32) ^ 0x9E37_79B9_7F4A_7C15)
            },
            rv_sent: None,
            recording: None,
            master: None,
        };
        s.refresh_resources();
        Ok(s)
    }

    /// Replaces the scripts (used once the world exists: the runtime needs it).
    pub fn set_scripts(&mut self, scripts: Box<dyn Scripts>) {
        self.scripts = scripts;
        self.refresh_resources();
    }

    /// The world sync from the config: its mode, and what server.cfg set (forced: in `host` mode
    /// the source's game takes it too).
    fn world_sync_of(cfg: &ServerConfig) -> crate::worldsync::WorldSync {
        let mut s = crate::worldsync::WorldSync::new(cfg.world_mode);
        s.ms_per_minute = cfg.clock_ms_per_minute.clamp(100, 600_000);
        s.transition = cfg.weather_transition.clamp(0.0, 600.0);
        if cfg.world_weather != 0 {
            s.set_weather(cfg.world_weather, None, 0);
        }
        if let Some((h, m)) = cfg.world_time {
            s.set_clock(u32::from(h), u32::from(m), 0, 0);
        }
        if cfg.world_freeze {
            s.set_paused(true, 0);
        }
        s
    }

    /// Time and weather: the server's own clock moves on, the source is chosen, and what changed
    /// (or every couple of seconds, all of it) goes to everyone.
    fn world_pass(&mut self, now_ms: u64, elect: bool) {
        let mut w = self.world.borrow_mut();
        let now_ms = now_ms.max(1);
        w.sync.advance(now_ms);
        if elect && w.sync.mode == crate::worldsync::WorldMode::Host {
            let players: Vec<crate::worldsync::Candidate> = w
                .active()
                .map(|p| crate::worldsync::Candidate { id: p.id, local: is_local(&p.endpoint), willing: p.world_sync })
                .collect();
            let before = w.sync.source;
            if w.sync.elect(&players) {
                let name = w.players.get(&w.sync.source).map(|p| p.name.clone());
                match name {
                    Some(n) => {
                        let src = w.sync.source;
                        w.print(format!("time and weather now come from {n}'s game [{src}]"));
                    }
                    None if before != SERVER_ID => w.print("time and weather: nobody to take them from"),
                    None => {}
                }
            }
        }
        let anyone = w.active().next().is_some();
        if let Some(m) = w.sync.due(now_ms, anyone) {
            w.send(Target::All, m);
        }
    }

    /// Looks held back by the relay rate go out.
    fn look_pass(&mut self, now_ms: u64) {
        let mut w = self.world.borrow_mut();
        let due: Vec<(u16, u64, Vec<u64>)> = w
            .players
            .values_mut()
            .filter(|p| p.look_pending && now_ms.saturating_sub(p.look_sent_ms) >= crate::world::LOOK_RELAY_MS)
            .filter_map(|p| {
                p.look_pending = false;
                p.look_sent_ms = now_ms;
                p.look.clone().map(|(m, i)| (p.id, m, i))
            })
            .collect();
        for (player, model, items) in due {
            w.send(Target::AllExcept(player), ServerMsg::Look { player, model, items });
        }
        let due: Vec<(u16, Vec<u32>)> = w
            .players
            .values_mut()
            .filter(|p| p.loadout_pending && now_ms.saturating_sub(p.loadout_sent_ms) >= crate::world::LOOK_RELAY_MS)
            .filter_map(|p| {
                p.loadout_pending = false;
                p.loadout_sent_ms = now_ms;
                p.loadout.clone().map(|l| (p.id, l))
            })
            .collect();
        for (player, weapons) in due {
            w.send(Target::AllExcept(player), ServerMsg::Loadout { player, weapons });
        }
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.net.local_addr().unwrap_or(self.cfg.endpoint)
    }

    fn refresh_resources(&mut self) {
        self.resources = self.scripts.client_resources();
        self.manifest = manifest_hash(&self.resources);
    }

    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn print(&self, line: impl Into<String>) {
        self.world.borrow_mut().print(line);
    }

    /// Takes the console output produced since the last call.
    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut self.world.borrow_mut().log)
    }

    fn send_to(&mut self, id: u16, ch: Channel, msg: &ServerMsg) {
        let conn = self.world.borrow().players.get(&id).map(|p| p.conn);
        if let Some(conn) = conn {
            self.net.send(conn, ch, &msg.encode());
        }
    }

    fn reject(&mut self, conn: ConnId, reason: &str) {
        self.net.send(conn, Channel::Reliable, &ServerMsg::Reject { reason: reason.to_string() }.encode());
        // Let the reject go out before the disconnect.
        self.net.flush(Instant::now());
        self.net.disconnect(conn, reason);
    }

    /// One server frame.
    pub fn tick(&mut self, now: Instant) {
        self.world.borrow_mut().now_ms = self.now_ms();
        self.net.update(now);
        while let Some(ev) = self.net.poll() {
            match ev {
                Event::Connected(..) => {}
                Event::Disconnected(conn, reason) => {
                    if let Some(id) = self.conn_player.remove(&conn) {
                        self.player_gone(id, &reason);
                    }
                }
                Event::Message(conn, _, data) => match ClientMsg::decode(&data) {
                    Ok(m) => self.on_message(conn, m, now),
                    Err(e) => self.print(format!("bad message from connection {conn}: {e}")),
                },
                Event::Oob(from, data) => self.on_oob(from, &data),
            }
        }
        self.poll_deferred(now);
        if let Some(rv) = self.rendezvous
            && self.rv_sent.is_none_or(|t| now.saturating_duration_since(t) >= vimp_net::punch::REFRESH)
        {
            self.rv_sent = Some(now);
            let msg = format!("rv register {}{}", self.rv_secret, if self.public { " public" } else { "" });
            self.net.send_oob(rv, msg.as_bytes());
        }
        self.master_pass(now);
        self.record_pass();
        let now_ms = self.now_ms();
        self.scripts.tick(&self.world, now_ms);
        for m in self.scripts.take_resource_changes() {
            self.refresh_resources();
            self.world.borrow_mut().send(Target::All, m);
        }
        let cmds = std::mem::take(&mut self.world.borrow_mut().commands);
        for c in cmds {
            self.console(&c);
        }
        let drops = std::mem::take(&mut self.world.borrow_mut().drops);
        for (id, reason) in drops {
            self.drop_player(id, &reason);
        }
        // A fixed schedule, as the client's sends: "50 ms since the last" with Windows' 15.6 ms sleeps
        // sent every 62.5 ms (16/s, measured with vimp-ghost on 2026-12-08); behind by more than one
        // interval, it starts again from now.
        let interval = Duration::from_millis(1000 / u64::from(self.cfg.send_rate.max(1)));
        if now >= self.last_snapshot + interval {
            self.last_snapshot = if now.saturating_duration_since(self.last_snapshot) > interval * 2 { now } else { self.last_snapshot + interval };
            self.send_snapshots();
        }
        let mut elect = false;
        if now.saturating_duration_since(self.last_owner_pass) >= Duration::from_millis(500) {
            self.last_owner_pass = now;
            elect = true;
            let mut w = self.world.borrow_mut();
            w.migrate_ownership(self.cfg.owner_range);
            if self.cfg.population {
                w.population_roles(self.cfg.population_range);
            }
        }
        self.world_pass(now_ms, elect);
        self.look_pass(now_ms);
        self.flush_out();
        self.pump_downloads();
        self.net.flush(now);
    }

    /// Runs until `stop()`; ~60 frames a second.
    pub fn run(&mut self, mut stop: impl FnMut(&mut Self) -> bool) {
        while !stop(self) {
            let t = Instant::now();
            self.tick(t);
            let spent = t.elapsed();
            if spent < Duration::from_millis(15) {
                std::thread::sleep(Duration::from_millis(15) - spent);
            }
        }
        self.shutdown("server shutting down");
    }

    pub fn shutdown(&mut self, reason: &str) {
        if let Some((_, l)) = self.master.as_mut() {
            l.bye();
        }
        let ids: Vec<u16> = self.world.borrow().players.keys().copied().collect();
        for id in ids {
            self.drop_player(id, reason);
        }
        self.net.flush(Instant::now());
    }

    fn flush_out(&mut self) {
        let out = std::mem::take(&mut self.world.borrow_mut().out);
        if out.is_empty() {
            return;
        }
        let w = self.world.borrow();
        let active: Vec<(u16, u32)> = w.active().map(|p| (p.id, p.conn)).collect();
        // Messages for a joining player (One) also go before it is active.
        let all: HashMap<u16, u32> = w.players.values().map(|p| (p.id, p.conn)).collect();
        drop(w);
        for o in out {
            let bytes = o.msg.encode();
            let ch = match o.lane {
                Lane::Reliable => Channel::Reliable,
                Lane::Unreliable => Channel::Unreliable,
            };
            match o.to {
                Target::All => active.iter().for_each(|(_, c)| {
                    self.net.send(*c, ch, &bytes);
                }),
                Target::AllExcept(x) => active.iter().filter(|(id, _)| *id != x).for_each(|(_, c)| {
                    self.net.send(*c, ch, &bytes);
                }),
                Target::One(id) => {
                    if let Some(c) = all.get(&id) {
                        self.net.send(*c, ch, &bytes);
                    }
                }
            }
        }
    }

    fn send_snapshots(&mut self) {
        let w = self.world.borrow();
        let time_ms = w.now_ms as u32;
        let states: Vec<(u16, vimp_proto::PlayerState)> = w.active().filter_map(|p| p.state.map(|s| (p.id, s))).collect();
        let conns: Vec<(u16, u32)> = w.active().map(|p| (p.id, p.conn)).collect();
        drop(w);
        for (id, conn) in conns {
            let others: Vec<_> = states.iter().filter(|(o, _)| *o != id).copied().collect();
            // As many players a message as fit one packet.
            for p in vimp_net::fit_unreliable(&others, |c| ServerMsg::Snapshot { time_ms, players: c.to_vec() }.encode()) {
                self.net.send(conn, Channel::Unreliable, &p);
            }
        }
    }

    /// Lists this server on `url` with `key` (a heartbeat now and every minute).
    pub fn list_on(&mut self, url: &str, key: crate::master::LicenseKey) {
        match crate::master::Lister::start(url, key) {
            Ok(l) => {
                self.print(format!("listing on the master list {url}"));
                self.master = Some((url.to_string(), l));
            }
            Err(e) => self.print(format!("master list: cannot start ({e})")),
        }
    }

    /// The join id the master list gave, once listed.
    pub fn join_id(&self) -> Option<&str> {
        self.master.as_ref().and_then(|(_, l)| l.id.as_deref())
    }

    /// What a heartbeat tells the master list (the same details as the status query).
    pub fn heartbeat(&self) -> vimp_proto::master::Heartbeat {
        let i = self.status_info("");
        vimp_proto::master::Heartbeat {
            port: self.local_addr().port(),
            name: i.hostname,
            description: i.description,
            tags: i.tags,
            gametype: i.gametype,
            icon: i.icon,
            banner: i.banner,
            clients: i.clients,
            max_clients: i.max_clients,
            protocol: PROTOCOL_VERSION,
            locale: if self.cfg.locale.is_empty() { self.world.borrow().convar("locale").unwrap_or("").to_string() } else { self.cfg.locale.clone() },
            version: i.version,
            password: !self.cfg.password.is_empty(),
        }
    }

    fn master_pass(&mut self, now: Instant) {
        let Some((_, l)) = self.master.as_ref() else { return };
        if l.due(now) {
            let hb = self.heartbeat();
            if let Some((_, l)) = self.master.as_mut() {
                l.send(hb, now);
            }
        }
        let lines = match self.master.as_mut() {
            Some((url, l)) => l.poll(url),
            None => Vec::new(),
        };
        for line in lines {
            self.print(line);
        }
    }

    /// What the status query answers (`text`: the query, for its challenge).
    pub fn status_info(&self, text: &str) -> vimp_proto::status::ServerInfo {
        let w = self.world.borrow();
        // A server.cfg value, else a `sets` convar of the FiveM name (set at any time).
        let pick = |cfg: &str, convar: &str| if cfg.is_empty() { w.convar(convar).unwrap_or("").to_string() } else { cfg.to_string() };
        vimp_proto::status::ServerInfo {
            hostname: w.hostname.clone(),
            clients: u16::try_from(w.active().count()).unwrap_or(u16::MAX),
            max_clients: w.max_clients,
            protocol: Some(PROTOCOL_VERSION),
            challenge: vimp_proto::status::parse_query(text).unwrap_or_default(),
            password: Some(!self.cfg.password.is_empty()),
            version: env!("CARGO_PKG_VERSION").to_string(),
            description: pick(&self.cfg.description, "sv_projectDesc"),
            tags: if self.cfg.tags.is_empty() { vimp_proto::status::parse_tags(w.convar("tags").unwrap_or("")) } else { self.cfg.tags.clone() },
            gametype: pick(&self.cfg.gametype, "gametype"),
            icon: pick(&self.cfg.icon, "sv_icon"),
            banner: pick(&self.cfg.banner, "banner_detail"),
            players: w.active().map(|p| p.name.clone()).collect(),
            mods: self.resources.iter().map(|r| r.name.clone()).collect(),
        }
    }

    fn on_oob(&mut self, from: SocketAddr, data: &[u8]) {
        let text = String::from_utf8_lossy(data).into_owned();
        let mut it = text.splitn(3, ' ');
        match it.next().unwrap_or("") {
            "getinfo" => {
                // The status query (server browsers, the launcher's LAN search); see
                // vimp_proto::status. Same answer from a dedicated and a listen server; the
                // browser's details only as far as the question's size allows.
                let info = self.status_info(&text);
                let limit = data.len().min(vimp_proto::status::QUERY_PAD_FULL);
                self.net.send_oob(from, info.encode_within(limit).as_bytes());
            }
            "rv" if Some(from) == self.rendezvous => match vimp_net::punch::parse_reply(&text) {
                Some(vimp_net::punch::RvReply::Registered { code, public }) => {
                    if self.room_code.as_deref() != Some(code.as_str()) {
                        self.print(format!("room code {code} (public address {public})"));
                    }
                    self.room_code = Some(code);
                }
                Some(vimp_net::punch::RvReply::Peer { addr }) => {
                    // Opens our NAT toward the joining player; its connect retries get through.
                    for _ in 0..3 {
                        self.net.send_punch(addr);
                    }
                }
                _ => {}
            },
            "rcon" => {
                let (pass, cmd) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
                let reply = if self.rcon_password.is_empty() {
                    "print rcon is off (set rcon_password)".to_string()
                } else if pass != self.rcon_password {
                    self.print(format!("rcon: bad password from {from}"));
                    "print Invalid password.".to_string()
                } else {
                    self.print(format!("rcon from {from}: {cmd}"));
                    let before = self.world.borrow().log.len();
                    self.console(cmd);
                    let w = self.world.borrow();
                    format!("print {}", w.log[before.min(w.log.len())..].join("\n"))
                };
                self.net.send_oob(from, reply.as_bytes());
            }
            _ => {}
        }
    }

    fn on_message(&mut self, conn: ConnId, m: ClientMsg, now: Instant) {
        let Some(&id) = self.conn_player.get(&conn) else {
            if let ClientMsg::Hello { proto, name, build, password } = m {
                self.on_hello(conn, proto, &name, &build, &password, now);
            }
            return;
        };
        let phase = self.world.borrow().players.get(&id).map(|p| p.phase);
        let Some(phase) = phase else { return };
        match m {
            ClientMsg::Hello { .. } => {}
            ClientMsg::RequestFile { resource, path } => {
                if matches!(phase, Phase::Downloading | Phase::Active) {
                    self.request_file(id, resource, path);
                }
            }
            ClientMsg::ResourcesReady { manifest } => {
                if phase != Phase::Downloading {
                    return;
                }
                if manifest != self.manifest {
                    self.print(format!("player {id}: resource hash mismatch: refused"));
                    self.reject(conn, "your resources do not match the server's (hash mismatch); reconnect to download again");
                    self.conn_player.remove(&conn);
                    self.downloads.remove(&id);
                    self.world.borrow_mut().players.remove(&id);
                    return;
                }
                self.activate(id);
            }
            _ if phase != Phase::Active => {}
            ClientMsg::State(s) => {
                let mut w = self.world.borrow_mut();
                let now_ms = w.now_ms;
                let mut died = None;
                if let Some(p) = w.players.get_mut(&id) {
                    let dead = s.has(vimp_proto::flags::DEAD);
                    if dead && !p.dead {
                        died = Some((p.name.clone(), p.last_hit.filter(|h| now_ms.saturating_sub(h.1) <= KILL_CREDIT_MS).map(|h| h.0)));
                        p.last_hit = None;
                    }
                    p.dead = dead;
                    p.state = Some(s);
                    p.last_state_ms = now_ms;
                }
                if let Some((victim, by)) = died.filter(|_| self.cfg.death_messages) {
                    let killer = by.and_then(|k| w.players.get(&k)).map(|k| k.name.clone());
                    let text = death_line(&victim, killer.as_deref());
                    w.print(text.clone());
                    w.send(Target::All, ServerMsg::ChatLine { author: String::new(), text, rgb: 0xFF9A9A });
                }
            }
            ClientMsg::Event { name, payload } => {
                self.scripts.net_event(&self.world, id, &name, &payload);
            }
            ClientMsg::StateBag { bag, key, value, replicated } => {
                let ok = self.world.borrow().may_set_bag(id, bag);
                if !ok {
                    return;
                }
                let Ok(v) = Value::from_msgpack(&value) else { return };
                self.world.borrow_mut().bag_set(bag, &key, v, replicated, id);
            }
            ClientMsg::EntityCreate { local_id, kind, model, pos, heading, population } => {
                let mut w = self.world.borrow_mut();
                let made = w.players.get(&id).map_or(0, |p| p.entities_made);
                let mine = w.entities.values().filter(|e| e.creator == Some(id) && e.population == population).count() as u32;
                let limit = if population { self.cfg.max_population_per_player } else { self.cfg.max_entities_per_player };
                if population && !self.cfg.population {
                    return;
                }
                if mine >= limit {
                    w.print(format!("player {id}: entity limit reached"));
                    return;
                }
                let net_id = w.create_entity(kind, model, pos, heading, Some(id), id);
                if let Some(e) = w.entities.get_mut(&net_id) {
                    e.population = population;
                }
                if let Some(p) = w.players.get_mut(&id) {
                    p.entities_made = made + 1;
                }
                let e = w.entities[&net_id].clone();
                w.send(Target::One(id), World::entity_created_msg(&e, local_id));
                w.send(Target::AllExcept(id), World::entity_created_msg(&e, 0));
            }
            ClientMsg::EntityDelete { net_id } => {
                let mut w = self.world.borrow_mut();
                let ok = w.entities.get(&net_id).is_some_and(|e| e.owner == id || e.creator == Some(id));
                if ok {
                    w.delete_entity(net_id);
                }
            }
            ClientMsg::EntityStates(states) => {
                let mut w = self.world.borrow_mut();
                let mut relay = Vec::new();
                let mut said = Vec::new();
                for (net_id, st) in states {
                    match w.entities.get_mut(&net_id) {
                        Some(e) if e.owner == id => {
                            e.state = st;
                            e.heading = st.rot[2];
                            relay.push((net_id, st));
                        }
                        // Not theirs: dropped. Said now and then, to see a car whose owner and sender disagree.
                        other => {
                            let owner = other.map(|e| e.owner);
                            let n = self.dropped_states.entry(net_id).or_insert(0);
                            *n += 1;
                            // An entity just deleted here gets a last state or two in flight (population let
                            // go: ~900 lines a session): said only if they keep coming.
                            let first = if owner.is_some() { 1 } else { 10 };
                            if *n == first || *n % 200 == 0 {
                                said.push(format!("states for {net_id} from player {id} dropped ({n} so far): its owner here is {owner:?}"));
                            }
                        }
                    }
                }
                // As many a message as fit one packet (a bigger one is refused and lost).
                for (run, _) in vimp_net::unreliable_runs(&relay, |c| ServerMsg::EntityStates(c.to_vec()).encode()) {
                    w.out.push(crate::world::Outgoing {
                        to: Target::AllExcept(id),
                        lane: Lane::Unreliable,
                        msg: ServerMsg::EntityStates(relay[run].to_vec()),
                    });
                }
                drop(w);
                for line in said {
                    self.print(line);
                }
            }
            ClientMsg::VehicleDetails(details) => {
                // Only its owner's, only vehicles; kept (merged) for players who see it later.
                let mut w = self.world.borrow_mut();
                let mut relay = Vec::new();
                for (net_id, d) in details {
                    if let Some(e) = w.entities.get_mut(&net_id)
                        && e.owner == id
                        && e.kind == EntityKind::Vehicle
                    {
                        e.detail = Some(match &e.detail {
                            Some(old) => old.merged(&d),
                            None => d.clone(),
                        });
                        relay.push((net_id, d));
                    }
                }
                // As many a message as fit one packet (a bigger one is refused and lost).
                for (run, _) in vimp_net::unreliable_runs(&relay, |c| ServerMsg::VehicleDetails(c.to_vec()).encode()) {
                    w.out.push(crate::world::Outgoing {
                        to: Target::AllExcept(id),
                        lane: Lane::Unreliable,
                        msg: ServerMsg::VehicleDetails(relay[run].to_vec()),
                    });
                }
            }
            ClientMsg::Command { line } => {
                if !self.scripts.command(&self.world, id, &line) {
                    let cmd = line.split_whitespace().next().unwrap_or("").to_string();
                    self.world.borrow_mut().send(
                        Target::One(id),
                        ServerMsg::ChatLine { author: "server".into(), text: format!("unknown command: {cmd}"), rgb: 0xFF8080 },
                    );
                }
            }
            ClientMsg::Chat { text } => {
                let text: String = text.chars().filter(|c| !c.is_control()).take(256).collect();
                if text.trim().is_empty() {
                    return;
                }
                if let Some(cmd) = text.strip_prefix('/') {
                    self.on_message(conn, ClientMsg::Command { line: cmd.to_string() }, now);
                    return;
                }
                let author = self.world.borrow().players.get(&id).map(|p| p.name.clone()).unwrap_or_default();
                if !self.scripts.chat(&self.world, id, &author, &text) {
                    self.world.borrow_mut().send(Target::All, ServerMsg::ChatLine { author, text, rgb: 0xFFFFFF });
                }
            }
            ClientMsg::Bye => self.drop_player(id, "left"),
            ClientMsg::Shot { from, to, weapon } => {
                // Replayed on the shooter's replica by everyone near enough to see it.
                let mut w = self.world.borrow_mut();
                let at = w.player_pos(id).unwrap_or(from);
                let range = self.cfg.combat_range;
                let near: Vec<u16> = w
                    .active()
                    .filter(|p| p.id != id && p.state.is_none_or(|s| dist(s.pos, at) <= range))
                    .map(|p| p.id)
                    .collect();
                for to_id in near {
                    w.out.push(crate::world::Outgoing { to: Target::One(to_id), lane: Lane::Unreliable, msg: ServerMsg::Shot { player: id, from, to, weapon } });
                }
            }
            ClientMsg::Prefs { population_priority, world_sync } => {
                if let Some(p) = self.world.borrow_mut().players.get_mut(&id) {
                    p.pop_priority = population_priority;
                    p.world_sync = world_sync;
                }
            }
            ClientMsg::World(st) => {
                let mut w = self.world.borrow_mut();
                let now_ms = w.now_ms;
                w.sync.report(id, st, now_ms);
            }
            ClientMsg::Coop { to, msg } => {
                // Passed on as it is (the receiving game decides; a summon is only a request):
                // to one player that is here, or to everyone else.
                let mut w = self.world.borrow_mut();
                let now_ms = w.now_ms;
                if !w.players.get_mut(&id).is_some_and(|p| p.coop.take(now_ms)) {
                    return;
                }
                if to == SERVER_ID {
                    w.send(Target::AllExcept(id), ServerMsg::Coop { from: id, msg });
                } else if to != id && w.players.contains_key(&to) {
                    w.send(Target::One(to), ServerMsg::Coop { from: id, msg });
                }
            }
            ClientMsg::Look { model, items } => {
                // Kept for late joiners; passed on at most every LOOK_RELAY_MS (the rest by
                // look_pass), so a client sending fast cannot flood the others.
                let mut w = self.world.borrow_mut();
                let now_ms = w.now_ms;
                let Some(p) = w.players.get_mut(&id) else { return };
                let look = (model, items);
                if p.look.as_ref() == Some(&look) {
                    return;
                }
                p.look = Some(look);
                if now_ms.saturating_sub(p.look_sent_ms) >= crate::world::LOOK_RELAY_MS {
                    p.look_sent_ms = now_ms;
                    p.look_pending = false;
                    let (model, items) = p.look.clone().unwrap_or_default();
                    w.send(Target::AllExcept(id), ServerMsg::Look { player: id, model, items });
                } else {
                    p.look_pending = true;
                }
            }
            ClientMsg::Loadout { weapons } => {
                // As looks: kept for late joiners, passed on at most every LOOK_RELAY_MS.
                let mut w = self.world.borrow_mut();
                let now_ms = w.now_ms;
                let Some(p) = w.players.get_mut(&id) else { return };
                if p.loadout.as_ref() == Some(&weapons) {
                    return;
                }
                p.loadout = Some(weapons);
                if now_ms.saturating_sub(p.loadout_sent_ms) >= crate::world::LOOK_RELAY_MS {
                    p.loadout_sent_ms = now_ms;
                    p.loadout_pending = false;
                    let weapons = p.loadout.clone().unwrap_or_default();
                    w.send(Target::AllExcept(id), ServerMsg::Loadout { player: id, weapons });
                } else {
                    p.loadout_pending = true;
                }
            }
            ClientMsg::EntityOutfit { entity, outfit } => {
                // Its owner's word only; kept for players who see it later.
                let mut w = self.world.borrow_mut();
                let Some(e) = w.entities.get_mut(&entity).filter(|e| e.owner == id && e.kind == EntityKind::Ped) else { return };
                if e.outfit == Some(outfit) {
                    return;
                }
                e.outfit = Some(outfit);
                w.send(Target::AllExcept(id), ServerMsg::EntityOutfit { entity, outfit });
            }
            ClientMsg::EntityCombat(c) => {
                // A population host's armed ped: only its owner speaks for it.
                let mut w = self.world.borrow_mut();
                let now_ms = w.now_ms;
                let owns = w.entities.get(&c.entity).is_some_and(|e| e.owner == id);
                if !owns || !w.players.get_mut(&id).is_some_and(|p| p.combat.take(now_ms)) {
                    return;
                }
                w.send(Target::AllExcept(id), ServerMsg::EntityCombat(c));
            }
            ClientMsg::Damage { victim, amount, weapon } => {
                // FiveM's weapon damage event: the attacker's game saw the hit; the victim's owner
                // applies it. Self-damage and damage to unowned entities go nowhere.
                if !self.cfg.friendly_fire {
                    return;
                }
                let mut w = self.world.borrow_mut();
                let now_ms = w.now_ms;
                if !w.players.get_mut(&id).is_some_and(|p| p.hits.take(now_ms)) {
                    return;
                }
                let owner = match victim {
                    Victim::Player(p) => w.is_active(p).then_some(p),
                    Victim::Entity(n) => w.entities.get(&n).map(|e| e.owner).filter(|o| *o != SERVER_ID),
                };
                if let Some(owner) = owner.filter(|o| *o != id) {
                    if let Victim::Player(p) = victim
                        && let Some(v) = w.players.get_mut(&p)
                    {
                        v.last_hit = Some((id, now_ms));
                    }
                    w.send(Target::One(owner), ServerMsg::Damage { attacker: id, victim, amount, weapon });
                }
            }
        }
    }

    fn on_hello(&mut self, conn: ConnId, proto: u16, name: &str, _build: &str, password: &str, now: Instant) {
        if proto != PROTOCOL_VERSION {
            self.reject(conn, &format!("protocol {proto} is not this server's ({PROTOCOL_VERSION}): update vimp"));
            return;
        }
        if !self.cfg.password.is_empty() && password != self.cfg.password {
            self.reject(conn, "wrong password");
            return;
        }
        // A player of this name from the same address that has gone quiet (its game crashed or was
        // restarted): the new connection takes its place now, not after the 10 s timeout, and no
        // second body stands there meanwhile (ReVIved-MP's crash/rejoin).
        let ip = self.net.addr_of(conn).map(|a| a.ip());
        let stale: Vec<u16> = {
            let w = self.world.borrow();
            w.players
                .values()
                .filter(|p| p.name.eq_ignore_ascii_case(&clean_name(name)) && ip.is_some() && self.net.addr_of(p.conn).map(|a| a.ip()) == ip)
                .filter(|p| self.net.quiet_for(p.conn, now).is_some_and(|q| q >= REJOIN_QUIET))
                .map(|p| p.id)
                .collect()
        };
        for old in stale {
            self.print(format!("player {old} rejoined from the same address: the old connection is dropped"));
            self.drop_player(old, "rejoined");
        }
        let count = self.world.borrow().players.len();
        if count >= usize::from(self.cfg.max_clients) {
            self.reject(conn, "server is full");
            return;
        }
        // Lowest free id from 1 (FiveM's server ids are small numbers).
        let id = {
            let w = self.world.borrow();
            let mut id = self.next_player.max(1);
            for _ in 0..65534 {
                if !w.players.contains_key(&id) && id != SERVER_ID && id != 0 {
                    break;
                }
                id = id.wrapping_add(1);
            }
            id
        };
        self.next_player = 1;
        let endpoint = self.net.addr_of(conn).map(|a| a.to_string()).unwrap_or_default();
        let name = clean_name(name);
        let now_ms = self.now_ms();
        self.world.borrow_mut().players.insert(
            id,
            Player {
                id,
                conn,
                name: name.clone(),
                endpoint: endpoint.clone(),
                phase: Phase::Connecting,
                state: None,
                joined_ms: now_ms,
                last_state_ms: 0,
                entities_made: 0,
                // Not sharing population until its Prefs say it does.
                pop_priority: 0,
                pop_host: SERVER_ID,
                pop_followers: Vec::new(),
                world_sync: true,
                look: None,
                look_sent_ms: 0,
                look_pending: false,
                loadout: None,
                loadout_sent_ms: 0,
                loadout_pending: false,
                hits: crate::world::RateBudget::hits(),
                combat: crate::world::RateBudget::combat(),
                coop: crate::world::RateBudget::coop(),
                last_hit: None,
                dead: false,
            },
        );
        self.conn_player.insert(conn, id);
        self.print(format!("connecting: {name} [{id}] from {endpoint}"));
        match self.scripts.connecting(&self.world, id, &name, &endpoint) {
            Verdict::Allow => self.welcome(id),
            Verdict::Reject(r) => self.refuse(id, &r),
            Verdict::Wait => self.deferred.push((id, now)),
        }
    }

    fn poll_deferred(&mut self, now: Instant) {
        let waiting = std::mem::take(&mut self.deferred);
        for (id, since) in waiting {
            if !self.world.borrow().players.contains_key(&id) {
                continue;
            }
            match self.scripts.poll_connecting(&self.world, id) {
                Verdict::Allow => self.welcome(id),
                Verdict::Reject(r) => self.refuse(id, &r),
                Verdict::Wait if now.saturating_duration_since(since) > Duration::from_secs(60) => self.refuse(id, "connection deferral timed out"),
                Verdict::Wait => self.deferred.push((id, since)),
            }
        }
    }

    fn refuse(&mut self, id: u16, reason: &str) {
        self.downloads.remove(&id);
        let conn = self.world.borrow_mut().players.remove(&id).map(|p| p.conn);
        if let Some(conn) = conn {
            self.print(format!("refused [{id}]: {reason}"));
            self.conn_player.remove(&conn);
            self.reject(conn, reason);
        }
    }

    fn welcome(&mut self, id: u16) {
        let msg = ServerMsg::Welcome {
            proto: PROTOCOL_VERSION,
            player_id: id,
            server_name: self.world.borrow().hostname.clone(),
            max_clients: self.cfg.max_clients,
            resources: self.resources.clone(),
            manifest: self.manifest,
        };
        if let Some(p) = self.world.borrow_mut().players.get_mut(&id) {
            p.phase = Phase::Downloading;
        }
        self.send_to(id, Channel::Reliable, &msg);
    }

    fn request_file(&mut self, id: u16, resource: String, path: String) {
        let advertised = self.resources.iter().filter(|r| r.name == resource).flat_map(|r| &r.files).find(|f| f.path == path).map(|f| f.hash);
        if advertised.is_none() {
            self.send_to(id, Channel::Reliable, &ServerMsg::FileChunk { resource, path, offset: 0, total: 0, data: Vec::new() });
            return;
        }
        let pending = self.downloads.entry(id).or_default();
        match pending.iter_mut().find(|f| f.resource == resource && f.path == path) {
            // Asked for again while on its way (its resource restarted): sent again from the start,
            // which the client waits for (it lets the rest of the earlier transfer go). Read again
            // only if the file changed since it was read: asking over and over costs no reads.
            Some(f) => {
                if f.hash != advertised {
                    f.data = None;
                }
                f.offset = 0;
            }
            None => pending.push_back(FileTransfer { resource, path, data: None, hash: None, offset: 0 }),
        }
    }

    fn pump_downloads(&mut self) {
        let world = self.world.borrow();
        self.downloads.retain(|id, pending| {
            let Some(player) = world.players.get(id) else { return false };
            for _ in 0..DOWNLOAD_CHUNKS_PER_TICK {
                let Some(file) = pending.front_mut() else { break };
                let Some(queued) = self.net.queued_reliable_bytes(player.conn) else { return false };
                if queued >= DOWNLOAD_QUEUE_BYTES {
                    break;
                }
                if file.data.is_none() {
                    // Recheck the advertised list when opening a file queued before a resource stop.
                    let listed = self.resources.iter().filter(|r| r.name == file.resource).flat_map(|r| &r.files).find(|f| f.path == file.path).map(|f| f.hash);
                    file.hash = listed;
                    file.data = Some(if listed.is_some() { self.scripts.client_file(&file.resource, &file.path).unwrap_or_default() } else { Vec::new() });
                }
                let Some(data) = file.data.as_ref() else { break };
                let end = (file.offset + CHUNK).min(data.len());
                let msg = ServerMsg::FileChunk {
                    resource: file.resource.clone(),
                    path: file.path.clone(),
                    offset: file.offset as u32,
                    total: data.len() as u32,
                    data: data[file.offset..end].to_vec(),
                };
                if !self.net.send(player.conn, Channel::Reliable, &msg.encode()) {
                    return false;
                }
                file.offset = end;
                if end == data.len() {
                    pending.pop_front();
                }
            }
            !pending.is_empty()
        });
    }

    fn activate(&mut self, id: u16) {
        let (name, world_msgs) = {
            let mut w = self.world.borrow_mut();
            let Some(p) = w.players.get_mut(&id) else { return };
            p.phase = Phase::Active;
            let name = p.name.clone();
            let mut msgs = vec![ServerMsg::Ready];
            for o in w.active().filter(|o| o.id != id) {
                msgs.push(ServerMsg::PlayerJoined { id: o.id, name: o.name.clone() });
                if let Some((model, items)) = &o.look {
                    msgs.push(ServerMsg::Look { player: o.id, model: *model, items: items.clone() });
                }
                if let Some(weapons) = &o.loadout {
                    msgs.push(ServerMsg::Loadout { player: o.id, weapons: weapons.clone() });
                }
            }
            for (bag, entries) in &w.bags {
                for (k, e) in entries.iter().filter(|(_, e)| e.replicated) {
                    msgs.push(ServerMsg::StateBag { bag: *bag, key: k.clone(), value: e.value.to_msgpack() });
                }
            }
            for e in w.entities.values() {
                msgs.push(World::entity_created_msg(e, 0));
                if let Some(d) = &e.detail {
                    // Shown as it is now, not as it was made.
                    msgs.push(ServerMsg::VehicleDetails(vec![(e.net_id, d.clone())]));
                }
                if let Some(outfit) = e.outfit {
                    msgs.push(ServerMsg::EntityOutfit { entity: e.net_id, outfit });
                }
            }
            if w.sync.mode != crate::worldsync::WorldMode::Off {
                // Not forced: a joining player is never the one a script's change was for.
                let mut m = w.sync.message();
                if let ServerMsg::World { forced, .. } = &mut m {
                    *forced = false;
                }
                msgs.push(m);
            }
            (name, msgs)
        };
        for m in &world_msgs {
            self.send_to(id, Channel::Reliable, m);
        }
        self.world.borrow_mut().send(Target::AllExcept(id), ServerMsg::PlayerJoined { id, name: name.clone() });
        self.print(format!("joined: {name} [{id}]"));
        self.scripts.joined(&self.world, id);
    }

    fn player_gone(&mut self, id: u16, reason: &str) {
        self.downloads.remove(&id);
        let p = self.world.borrow().players.get(&id).cloned();
        let Some(p) = p else { return };
        self.deferred.retain(|(d, _)| *d != id);
        if p.phase == Phase::Active {
            self.print(format!("dropped: {} [{id}] ({reason})", p.name));
            // playerDropped handlers still see the player (GetPlayerName(source) and so on).
            self.scripts.dropped(&self.world, id, reason);
        }
        self.world.borrow_mut().players.remove(&id);
        if p.phase == Phase::Active {
            let mut w = self.world.borrow_mut();
            w.bags.remove(&BagId::Player(id));
            w.send(Target::All, ServerMsg::PlayerLeft { id, reason: reason.to_string() });
            if w.sync.source == id {
                // Chosen again on the next pass (its last report stays the world till then).
                w.sync.source = SERVER_ID;
                w.sync.dirty = true;
            }
            // Its entities find new owners (or go) at once.
            w.migrate_ownership(self.cfg.owner_range);
        }
    }

    /// Writes the active players' states to the recording (`sv_record`), ten times a second.
    fn record_pass(&mut self) {
        use std::io::Write;
        let Some(path) = self.cfg.record.clone() else { return };
        let now_ms = self.now_ms();
        if self.recording.is_none() {
            let opened = std::fs::OpenOptions::new().create(true).append(true).open(&path);
            match opened {
                Ok(f) => {
                    let mut w = std::io::BufWriter::new(f);
                    let _ = writeln!(w, "{}", vimp_proto::recording::HEADER);
                    self.print(format!("recording player states to {}", path.display()));
                    self.recording = Some((w, now_ms, 0));
                }
                Err(e) => {
                    self.print(format!("sv_record {}: {e}; not recording", path.display()));
                    self.cfg.record = None;
                    return;
                }
            }
        }
        let Some((out, start, last)) = self.recording.as_mut() else { return };
        if now_ms.saturating_sub(*last) < 100 {
            return;
        }
        *last = now_ms;
        let w = self.world.borrow();
        for p in w.players.values().filter(|p| p.phase == Phase::Active) {
            let Some(state) = p.state else { continue };
            let car_model = if state.vehicle == 0 { 0 } else { w.entities.get(&state.vehicle).map_or(0, |e| e.model) };
            let row = vimp_proto::recording::Row { ms: now_ms - *start, id: p.id, name: p.name.clone(), state, car_model };
            let _ = writeln!(out, "{}", vimp_proto::recording::format_row(&row));
        }
        let _ = out.flush();
    }

    /// Kicks a player (DropPlayer).
    pub fn drop_player(&mut self, id: u16, reason: &str) {
        let conn = self.world.borrow().players.get(&id).map(|p| p.conn);
        if let Some(conn) = conn {
            self.net.send(conn, Channel::Reliable, &ServerMsg::Kick { reason: reason.into() }.encode());
            self.net.flush(Instant::now());
            self.net.disconnect(conn, reason);
            self.conn_player.remove(&conn);
            self.player_gone(id, reason);
        }
    }

    /// A console line: built-in commands, else the scripts'.
    pub fn console(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let mut it = line.split_whitespace();
        let cmd = it.next().unwrap_or("").to_ascii_lowercase();
        let rest: Vec<&str> = it.collect();
        match cmd.as_str() {
            "status" => {
                let w = self.world.borrow();
                let mut lines = vec![format!("{} - {} / {} players, {} entities", w.hostname, w.active().count(), w.max_clients, w.entities.len())];
                for p in w.players.values() {
                    let rtt = self.net.stats(p.conn).map_or(0.0, |s| s.rtt_ms);
                    lines.push(format!("  [{}] {} {:?} {} ping {:.0} ms", p.id, p.name, p.phase, p.endpoint, rtt));
                }
                drop(w);
                lines.into_iter().for_each(|l| self.print(l));
            }
            "say" => {
                let text = rest.join(" ");
                self.world.borrow_mut().send(Target::All, ServerMsg::ChatLine { author: "console".into(), text, rgb: 0xFFD27F });
            }
            "world_weather" | "world_time" | "world_freeze" | "world" => {
                let now_ms = self.now_ms();
                let mut w = self.world.borrow_mut();
                if w.sync.mode == crate::worldsync::WorldMode::Off && cmd != "world" {
                    w.print("time and weather sync is off (sv_worldSync off)");
                    return;
                }
                match cmd.as_str() {
                    "world_weather" => match rest.first().map(|t| vimp_proto::weather::parse(t)).filter(|h| *h != 0) {
                        Some(h) => {
                            let t = rest.get(1).and_then(|s| s.parse::<f32>().ok());
                            w.sync.set_weather(h, t, now_ms);
                            w.print(format!("weather: {}", vimp_proto::weather::name(h)));
                        }
                        None => w.print("usage: world_weather <type (SUNNY, RAIN, 0x54A69840...)> [transition seconds]"),
                    },
                    "world_time" => {
                        let n = |i: usize| rest.get(i).and_then(|s| s.parse::<u32>().ok());
                        match (n(0), n(1).unwrap_or(0), n(2).unwrap_or(0)) {
                            (Some(h), m, s) if h < 24 && m < 60 && s < 60 => {
                                w.sync.set_clock(h, m, s, now_ms);
                                w.print(format!("time: {h:02}:{m:02}:{s:02}"));
                            }
                            _ => w.print("usage: world_time <hours 0-23> [minutes] [seconds]"),
                        }
                    }
                    "world_freeze" => {
                        let on = rest.first().is_none_or(|s| !matches!(s.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
                        w.sync.set_paused(on, now_ms);
                        w.print(format!("clock {}", if on { "frozen" } else { "running" }));
                    }
                    _ => {
                        let line = world_status(&w);
                        w.print(line);
                    }
                }
            }
            "kick" | "clientkick" => {
                let Some(id) = rest.first().and_then(|s| s.parse::<u16>().ok()) else {
                    self.print("usage: kick <id> [reason]");
                    return;
                };
                let reason = if rest.len() > 1 { rest[1..].join(" ") } else { "kicked".into() };
                self.drop_player(id, &reason);
            }
            _ => {
                if !self.scripts.command(&self.world, 0, line) {
                    self.print(format!("unknown command: {cmd}"));
                }
            }
        }
    }

    /// Creates a server-owned networked entity (CreateVehicle and friends on the server).
    pub fn create_entity(&mut self, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32) -> u32 {
        let mut w = self.world.borrow_mut();
        let id = w.create_entity(kind, model, pos, heading, None, SERVER_ID);
        let e = w.entities[&id].clone();
        w.send(Target::All, World::entity_created_msg(&e, 0));
        id
    }
}

/// Was this endpoint this machine (the listen server's own player joins on 127.0.0.1)?
fn is_local(endpoint: &str) -> bool {
    endpoint.parse::<SocketAddr>().is_ok_and(|a| a.ip().is_loopback())
}

/// `world`: the sync's mode, source, clock and weather.
fn world_status(w: &World) -> String {
    let s = &w.sync;
    let source = match s.source {
        SERVER_ID if s.mode == crate::worldsync::WorldMode::Server => "the server".to_string(),
        SERVER_ID => "nobody yet".to_string(),
        id => format!("{} [{id}]", w.players.get(&id).map_or("?", |p| p.name.as_str())),
    };
    match s.state {
        Some(st) => format!(
            "time and weather ({}): from {source}: {:02}:{:02}:{:02}{}, {} (changes over {} s)",
            s.mode.name(),
            st.hours,
            st.minutes,
            st.seconds,
            if st.paused { " (frozen)" } else { "" },
            vimp_proto::weather::name(st.weather),
            s.transition
        ),
        None => format!("time and weather ({}): from {source}: nothing known yet", s.mode.name()),
    }
}


/// A player silent this long is taken to be gone when its name joins again from its address.
pub const REJOIN_QUIET: Duration = Duration::from_millis(1500);

/// A death counts as a kill by the last player to hurt the victim this recently (ms).
pub const KILL_CREDIT_MS: u64 = 10_000;

/// The death announcer's line (ReVIved-MP's A89 kill feed): "Bob killed Ann" or "Ann died".
pub fn death_line(victim: &str, killer: Option<&str>) -> String {
    match killer {
        Some(k) => format!("{k} killed {victim}"),
        None => format!("{victim} died"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file asked for again while on its way is sent again from the start; it is read again only
    /// if its resource now advertises another version, so asking over and over costs no reads.
    #[test]
    fn a_file_asked_for_again_restarts_and_is_reread_only_when_changed() {
        let cfg = ServerConfig { endpoint: "127.0.0.1:0".parse().unwrap(), ..Default::default() };
        let mut s = Server::new(cfg, Box::new(NoScripts)).unwrap();
        let info = |hash| vimp_proto::msg::FileInfo { path: "web/a.bin".into(), size: 4, hash };
        s.resources = vec![ResourceInfo { name: "res".into(), files: vec![info([1; 16])] }];
        s.request_file(7, "res".into(), "web/a.bin".into());
        {
            let f = s.downloads.get_mut(&7).unwrap().front_mut().unwrap();
            // As pump_downloads leaves it after opening the file and sending a chunk.
            f.data = Some(b"old!".to_vec());
            f.hash = Some([1; 16]);
            f.offset = 2;
        }
        s.request_file(7, "res".into(), "web/a.bin".into());
        let f = s.downloads[&7].front().unwrap();
        assert_eq!((s.downloads[&7].len(), f.offset, f.data.as_deref()), (1, 0, Some(&b"old!"[..])), "restarted, not read again");
        s.resources = vec![ResourceInfo { name: "res".into(), files: vec![info([2; 16])] }];
        s.request_file(7, "res".into(), "web/a.bin".into());
        let f = s.downloads[&7].front().unwrap();
        assert!(f.data.is_none() && f.offset == 0, "changed: read again when sent");
    }

    #[test]
    fn local_endpoints() {
        assert!(is_local("127.0.0.1:50000"));
        assert!(is_local("[::1]:5"));
        assert!(!is_local("192.168.1.4:30120"));
        assert!(!is_local(""));
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  bob\u{7}  "), "bob");
        assert_eq!(clean_name(""), "player");
        assert_eq!(clean_name(&"x".repeat(50)).len(), 32);
    }

    #[test]
    fn status_carries_the_browsers_details() {
        let cfg = ServerConfig { endpoint: "127.0.0.1:0".parse().unwrap(), hostname: "Vice".into(), description: "Night races".into(), ..Default::default() };
        let s = Server::new(cfg, Box::new(NoScripts)).unwrap();
        // Not in server.cfg: the FiveM-style `sets` convars are used (set at any time).
        s.world.borrow_mut().set_convar("tags", "racing, eu", true, false);
        s.world.borrow_mut().set_convar("gametype", "Racing", true, false);
        s.world.borrow_mut().set_convar("sv_projectDesc", "not this one", true, false);
        let i = s.status_info(&vimp_proto::status::query_full("abc"));
        assert_eq!(i.challenge, "abc");
        assert_eq!((i.hostname.as_str(), i.description.as_str(), i.gametype.as_str()), ("Vice", "Night races", "Racing"));
        assert_eq!(i.tags, ["racing", "eu"]);
        assert!(i.players.is_empty());
        // An old launcher's small question still gets a small answer.
        assert!(i.encode_within(vimp_proto::status::QUERY_PAD).len() <= vimp_proto::status::QUERY_PAD);
    }
}
