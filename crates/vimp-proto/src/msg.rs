//! The messages client and server exchange (inside vimp-net's channels).
//!
//! Join flow (FiveM's, adapted):
//! 1. client `Hello` (protocol version, name, password)
//! 2. server `Welcome` (player id, server name, the resource list with file hashes) or `Reject`
//! 3. client downloads what it lacks (`RequestFile` -> `FileChunk`s), checks every hash, and
//!    sends `ResourcesReady` with the manifest hash it computed
//! 4. server checks the hash and sends `Ready` followed by the world: players, state bags,
//!    entities; the client starts its client scripts. A wrong hash is a `Reject`.

use crate::codec::{DecodeError, Reader, Result, Writer};
use crate::coop::CoopMsg;
use crate::vehicle::{VehicleDetail, read_details, write_details};

macro_rules! protocol_version {
    () => {
        15
    };
}
/// Bumped on every incompatible change; Hello carries it and the server refuses others.
pub const PROTOCOL_VERSION: u16 = protocol_version!();
/// The protocol as text, kept in built binaries (vimp.asi) so a launcher can tell which
/// protocol a plugin file speaks without loading it (see [`crate::status::protocol_in`]).
pub const PROTOCOL_TAG: &str = concat!("vimp-protocol=", protocol_version!(), ";");
/// Player id meaning "the server" (event source) or "nobody" (entity owner).
pub const SERVER_ID: u16 = 0xFFFF;
/// Most appearance items (clothing, hair) in one look.
pub const MAX_LOOK_ITEMS: usize = 64;
/// Most weapons in one loadout.
pub const MAX_LOADOUT: usize = 128;
/// Largest file chunk sent in one message.
pub const CHUNK: usize = 16 * 1024;

pub mod flags {
    pub const SPRINTING: u16 = 1;
    pub const RUNNING: u16 = 2;
    pub const JUMPING: u16 = 4;
    pub const IN_VEHICLE: u16 = 8;
    pub const DEAD: u16 = 16;
    pub const ENTERING_VEHICLE: u16 = 32;
    pub const WALKING: u16 = 64;
    /// Aiming a weapon (free aim, lock-on or from cover); `PlayerState::aim` is where.
    pub const AIMING: u16 = 128;
    /// Fired this sample (the shots themselves go as `Shot` messages).
    pub const SHOOTING: u16 = 256;
    /// Crouched (sent with `stance_sync = 1`).
    pub const CROUCHING: u16 = 512;
    /// Down: ragdolling or falling over (sent with `stance_sync = 1`); cleared once up again.
    pub const RAGDOLL: u16 = 1024;
    /// Pointing (the point key held, on foot): copies play the pointing gesture.
    pub const POINTING: u16 = 2048;
    /// Climbing or vaulting (the game's own reads): copies climb.
    pub const CLIMBING: u16 = 4096;
    /// The flashlight in hand is lit (`PlayerState::weapon` is the flashlight); `aim` is where it
    /// points while AIMING. Binoculars raised are AIMING with the binoculars in hand.
    pub const LIGHT_ON: u16 = 8192;
}

/// [`EntityState::flags`].
pub mod entity_flags {
    /// Dead (a ped) or destroyed (a vehicle) in its owner's game.
    pub const DEAD: u8 = 1;
    /// A ped that is down (knocked over, ragdolling) in its owner's game: its copies go down too.
    pub const DOWN: u8 = 2;
}

/// [`ClientMsg::EntityCombat`] flags.
pub mod combat_flags {
    /// It has a target (a player) it fights.
    pub const FIGHTING: u8 = 1;
    /// Police (the game's cop relationship group).
    pub const POLICE: u8 = 2;
}

/// What an armed ped of the sender's (a shared NPC it owns) does with its gun: `weapon` in hand
/// (0: none any more), the player it fights (`target`, [`SERVER_ID`] none), [`combat_flags`],
/// and `shots`, a count of shots fired that wraps (the receiver plays the difference).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntityCombat {
    pub entity: u32,
    pub weapon: u32,
    pub target: u16,
    pub flags: u8,
    pub shots: u8,
}

impl EntityCombat {
    fn write(&self, w: &mut Writer) {
        w.var(u64::from(self.entity)).u32(self.weapon).u16(self.target).u8(self.flags).u8(self.shots);
    }
    fn read(r: &mut Reader) -> Result<Self> {
        Ok(Self { entity: r.var()? as u32, weapon: r.u32()?, target: r.u16()?, flags: r.u8()?, shots: r.u8()? })
    }
}

/// Who a [`ClientMsg::Damage`] is for: a player's ped or a networked entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Victim {
    Player(u16),
    Entity(u32),
}

impl Victim {
    fn write(&self, w: &mut Writer) {
        match self {
            Victim::Player(id) => w.u8(0).var(u64::from(*id)),
            Victim::Entity(id) => w.u8(1).var(u64::from(*id)),
        };
    }
    fn read(r: &mut Reader) -> Result<Self> {
        match r.u8()? {
            0 => Ok(Victim::Player(r.var()? as u16)),
            1 => Ok(Victim::Entity(r.var()? as u32)),
            t => Err(DecodeError::BadTag("victim", u64::from(t))),
        }
    }
}

/// The world's clock and weather (time and weather sync, FiveM's vSync done by vimp): what the
/// authority's game shows, or what the server keeps itself (`sv_worldSync server`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WorldState {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    /// The clock stands still.
    pub paused: bool,
    /// The weather type (joaat of its name: SUNNY 0x614A1F91, RAIN 0x54A69840...; 0 unknown).
    pub weather: u32,
}

impl WorldState {
    /// Seconds since midnight.
    pub fn day_seconds(&self) -> u32 {
        u32::from(self.hours) * 3600 + u32::from(self.minutes) * 60 + u32::from(self.seconds)
    }
    /// From seconds since midnight (wrapped to a day).
    pub fn set_day_seconds(&mut self, s: u32) {
        let s = s % 86_400;
        self.hours = (s / 3600) as u8;
        self.minutes = (s / 60 % 60) as u8;
        self.seconds = (s % 60) as u8;
    }
    fn write(&self, w: &mut Writer) {
        w.u8(self.hours).u8(self.minutes).u8(self.seconds).bool(self.paused).u32(self.weather);
    }
    fn read(r: &mut Reader) -> Result<Self> {
        // Out-of-range clocks are wrapped, never trusted as given.
        let (h, m, s) = (r.u8()?, r.u8()?, r.u8()?);
        Ok(Self { hours: h % 24, minutes: m % 60, seconds: s % 60, paused: r.bool()?, weather: r.u32()? })
    }
}

/// A player's state, sent by its client ~20 times a second (unreliable, sequenced).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlayerState {
    /// The client's clock when sampled (ms), for interpolation.
    pub time_ms: u32,
    pub pos: [f32; 3],
    /// Radians, as GTA VI's natives use.
    pub heading: f32,
    pub vel: [f32; 3],
    pub speed: f32,
    /// The ped's 64-bit model key.
    pub model: u64,
    /// Net id of the vehicle the player is in (0: on foot).
    pub vehicle: u32,
    /// Seat in that vehicle (-1 the driver).
    pub seat: i8,
    pub health: u16,
    pub flags: u16,
    /// The weapon in hand (its 32-bit hash; 0 unknown or unarmed).
    pub weapon: u32,
    /// Where the player aims (world coordinates), while AIMING or SHOOTING.
    pub aim: [f32; 3],
    /// The ped's item-interaction state (a 32-bit name hash; 0: no item interaction running),
    /// e.g. the fishing rod's stages. Sent as read: copies set the same.
    pub item_state: u32,
}

impl PlayerState {
    pub fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }
    fn write(&self, w: &mut Writer) {
        w.u32(self.time_ms).vec3(self.pos).f32(self.heading).vec3(self.vel).f32(self.speed).u64(self.model);
        w.var(u64::from(self.vehicle)).u8(self.seat as u8).u16(self.health).u16(self.flags).u32(self.weapon).vec3(self.aim).u32(self.item_state);
    }
    fn read(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            time_ms: r.u32()?,
            pos: finite3(r.vec3()?),
            heading: finite(r.f32()?),
            vel: finite3(r.vec3()?),
            speed: finite(r.f32()?),
            model: r.u64()?,
            vehicle: r.var()? as u32,
            seat: r.u8()? as i8,
            health: r.u16()?,
            flags: r.u16()?,
            weapon: r.u32()?,
            aim: finite3(r.vec3()?),
            item_state: r.u32()?,
        })
    }
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}
fn finite3(v: [f32; 3]) -> [f32; 3] {
    [finite(v[0]), finite(v[1]), finite(v[2])]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum EntityKind {
    Ped = 1,
    Vehicle = 2,
    Object = 3,
}

impl EntityKind {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            1 => Ok(Self::Ped),
            2 => Ok(Self::Vehicle),
            3 => Ok(Self::Object),
            t => Err(DecodeError::BadTag("entity kind", u64::from(t))),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Ped => "ped",
            Self::Vehicle => "vehicle",
            Self::Object => "object",
        }
    }
}

/// A networked entity's transform, streamed by its owner.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EntityState {
    pub time_ms: u32,
    pub pos: [f32; 3],
    /// Pitch, roll, yaw in radians (yaw is the heading).
    pub rot: [f32; 3],
    pub vel: [f32; 3],
    /// Angular velocity (pitch, roll, yaw rates in rad/s), for extrapolation and steering.
    pub ang_vel: [f32; 3],
    /// Health in the owner's game (0 unknown).
    pub health: u16,
    /// [`entity_flags`].
    pub flags: u8,
    /// A ped's vehicle (net id; 0 on foot or not networked) and seat (-1 the driver).
    pub vehicle: u32,
    pub seat: i8,
    /// A vehicle's switches ([`crate::vehicle_flags`]: engine, lights, siren...), and which of
    /// them its owner's game could read (the others are not applied).
    pub vehicle_flags: u16,
    pub vehicle_known: u16,
    /// A vehicle's steering as its owner's game holds it, -127 (right) .. 127 (left) of full lock;
    /// valid when `vehicle_known` has [`crate::vehicle_flags::STEER`].
    pub steer: i8,
    /// A vehicle's pedals as its owner's game holds them: throttle -127 (reverse) .. 127, brake
    /// 0 .. 255, handbrake on; valid when `vehicle_known` has [`crate::vehicle_flags::PEDALS`].
    pub throttle: i8,
    pub brake: u8,
    pub handbrake: bool,
}

impl EntityState {
    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
    fn write(&self, w: &mut Writer) {
        w.u32(self.time_ms).vec3(self.pos).vec3(self.rot).vec3(self.vel).vec3(self.ang_vel).u16(self.health).u8(self.flags);
        w.var(u64::from(self.vehicle)).u8(self.seat as u8);
        w.var(u64::from(self.vehicle_flags)).var(u64::from(self.vehicle_known));
        w.u8(self.steer as u8).u8(self.throttle as u8).u8(self.brake).u8(u8::from(self.handbrake));
    }
    fn read(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            time_ms: r.u32()?,
            pos: finite3(r.vec3()?),
            rot: finite3(r.vec3()?),
            vel: finite3(r.vec3()?),
            ang_vel: finite3(r.vec3()?),
            health: r.u16()?,
            flags: r.u8()?,
            vehicle: r.var()? as u32,
            seat: r.u8()? as i8,
            vehicle_flags: r.var()? as u16,
            vehicle_known: r.var()? as u16,
            steer: r.u8()? as i8,
            throttle: r.u8()? as i8,
            brake: r.u8()?,
            handbrake: r.u8()? != 0,
        })
    }
}

/// Which state bag: `GlobalState`, `Player(id).state` or `Entity(net).state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BagId {
    Global,
    Player(u16),
    Entity(u32),
}

impl BagId {
    /// FiveM's bag names: `global`, `player:<id>`, `entity:<netid>`.
    pub fn name(&self) -> String {
        match self {
            BagId::Global => "global".into(),
            BagId::Player(id) => format!("player:{id}"),
            BagId::Entity(id) => format!("entity:{id}"),
        }
    }
    pub fn parse(name: &str) -> Option<Self> {
        if name == "global" {
            return Some(BagId::Global);
        }
        let (kind, id) = name.split_once(':')?;
        match kind {
            "player" => id.parse().ok().map(BagId::Player),
            "entity" => id.parse().ok().map(BagId::Entity),
            _ => None,
        }
    }
    fn write(&self, w: &mut Writer) {
        match self {
            BagId::Global => w.u8(0),
            BagId::Player(id) => w.u8(1).var(u64::from(*id)),
            BagId::Entity(id) => w.u8(2).var(u64::from(*id)),
        };
    }
    fn read(r: &mut Reader) -> Result<Self> {
        match r.u8()? {
            0 => Ok(BagId::Global),
            1 => Ok(BagId::Player(r.var()? as u16)),
            2 => Ok(BagId::Entity(r.var()? as u32)),
            t => Err(DecodeError::BadTag("bag", u64::from(t))),
        }
    }
}

/// A file a client needs: its path in the resource, size and content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub path: String,
    pub size: u32,
    pub hash: [u8; 16],
}

/// A resource as clients see it: only its client-side files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceInfo {
    pub name: String,
    pub files: Vec<FileInfo>,
}

impl ResourceInfo {
    fn write(&self, w: &mut Writer) {
        w.str(&self.name).var(self.files.len() as u64);
        for f in &self.files {
            w.str(&f.path).u32(f.size);
            w.buf.extend_from_slice(&f.hash);
        }
    }
    fn read(r: &mut Reader) -> Result<Self> {
        let name = r.str()?;
        let n = r.list_len()?;
        let mut files = Vec::with_capacity(n);
        for _ in 0..n {
            let path = r.str()?;
            let size = r.u32()?;
            let mut hash = [0u8; 16];
            hash.copy_from_slice(r.take(16)?);
            files.push(FileInfo { path, size, hash });
        }
        Ok(Self { name, files })
    }
}

/// The hash a client must report after downloading: over every resource's name and files.
pub fn manifest_hash(resources: &[ResourceInfo]) -> [u8; 16] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for r in resources {
        h.update((r.name.len() as u32).to_le_bytes());
        h.update(r.name.as_bytes());
        for f in &r.files {
            h.update((f.path.len() as u32).to_le_bytes());
            h.update(f.path.as_bytes());
            h.update(f.size.to_le_bytes());
            h.update(f.hash);
        }
    }
    let d = h.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&d[..16]);
    out
}

/// A file's content hash (first 16 bytes of SHA-256).
pub fn file_hash(data: &[u8]) -> [u8; 16] {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(data);
    let mut out = [0u8; 16];
    out.copy_from_slice(&d[..16]);
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientMsg {
    Hello { proto: u16, name: String, build: String, password: String },
    ResourcesReady { manifest: [u8; 16] },
    RequestFile { resource: String, path: String },
    State(PlayerState),
    /// TriggerServerEvent: the name and its arguments (a MessagePack array).
    Event { name: String, payload: Vec<u8> },
    StateBag { bag: BagId, key: String, value: Vec<u8>, replicated: bool },
    /// A networked entity this client made (it owns it); `local_id` comes back in EntityCreated.
    /// `population`: an ambient ped or vehicle of this client's game shared with the players
    /// near it (OneSync's population sync).
    EntityCreate { local_id: u32, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32, population: bool },
    EntityDelete { net_id: u32 },
    EntityStates(Vec<(u32, EntityState)>),
    Command { line: String },
    Chat { text: String },
    Bye,
    /// A shot this player fired: from its muzzle (about) toward `to`, with `weapon`.
    Shot { from: [f32; 3], to: [f32; 3], weapon: u32 },
    /// This player hurt someone else's ped or entity here (FiveM's weapon damage event): its
    /// owner applies it.
    Damage { victim: Victim, amount: u16, weapon: u32 },
    /// This client's wish to run the shared population (higher first; 0 never if another can),
    /// and whether it takes part in time and weather sync (`world_sync`).
    Prefs { population_priority: u8, world_sync: bool },
    /// The world sync authority's game clock and weather (only taken from the authority).
    World(WorldState),
    /// This player's look: its ped model and the appearance items it wears (clothing, hair),
    /// each a key `item | variant << 32`, in the game's order (at most [`MAX_LOOK_ITEMS`]).
    Look { model: u64, items: Vec<u64> },
    /// A co-op message for one player (`to`) or everyone else (`to` = [`SERVER_ID`]).
    Coop { to: u16, msg: CoopMsg },
    /// Vehicles this client owns: their detail (colours, damage, lock, health...), about twice
    /// a second each (see [`crate::vehicle`]).
    VehicleDetails(Vec<(u32, VehicleDetail)>),
    /// The weapons this player carries (32-bit hashes, at most [`MAX_LOADOUT`]), sent when they
    /// change (`share_loadout`): copies carry them too.
    Loadout { weapons: Vec<u32> },
    /// An armed ped this client owns (police sync): relayed to everyone else.
    EntityCombat(EntityCombat),
    /// A ped this client owns (a shared NPC) was dressed by the game from this outfit asset (a
    /// 12-byte reference): its copies are dressed from it too. Kept for late joiners.
    EntityOutfit { entity: u32, outfit: [u32; 3] },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ServerMsg {
    Welcome {
        proto: u16,
        player_id: u16,
        server_name: String,
        max_clients: u16,
        resources: Vec<ResourceInfo>,
        manifest: [u8; 16],
    },
    Reject { reason: String },
    FileChunk { resource: String, path: String, offset: u32, total: u32, data: Vec<u8> },
    Ready,
    PlayerJoined { id: u16, name: String },
    PlayerLeft { id: u16, reason: String },
    Snapshot { time_ms: u32, players: Vec<(u16, PlayerState)> },
    /// TriggerClientEvent: name and MessagePack array of arguments; `source` is SERVER_ID.
    Event { name: String, payload: Vec<u8>, source: u16 },
    StateBag { bag: BagId, key: String, value: Vec<u8> },
    EntityCreated { net_id: u32, owner: u16, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32, local_id: u32 },
    EntityDeleted { net_id: u32 },
    EntityOwner { net_id: u32, owner: u16 },
    EntityStates(Vec<(u32, EntityState)>),
    ChatLine { author: String, text: String, rgb: u32 },
    /// A resource started (or restarted) with these client files.
    ResourceStart(ResourceInfo),
    ResourceStop { name: String },
    Kick { reason: String },
    /// A player's shot, for the others to replay on its replica (visual: no damage).
    Shot { player: u16, from: [f32; 3], to: [f32; 3], weapon: u32 },
    /// Damage `attacker` did to something this client owns (its own ped or an entity).
    Damage { attacker: u16, victim: Victim, amount: u16, weapon: u32 },
    /// Who runs the ambient population this client sees: `host` = this client: it shares its
    /// own with `followers`; another player: this client shows that player's and suppresses its
    /// own; SERVER_ID: its own, unshared.
    Population { host: u16, followers: Vec<u16> },
    /// The world's clock and weather to show. `source`: the player whose game they come from
    /// (it does not apply them, unless `forced`: a script or the console set them), SERVER_ID
    /// when the server keeps them itself. `state` None: nothing known yet. `transition`: seconds
    /// a weather change takes (0: at once).
    World { source: u16, state: Option<WorldState>, transition: f32, forced: bool },
    /// Another player's look (as [`ClientMsg::Look`]): shown on its replica when the model matches.
    Look { player: u16, model: u64, items: Vec<u64> },
    /// A co-op message from player `from` (as [`ClientMsg::Coop`]).
    Coop { from: u16, msg: CoopMsg },
    /// Vehicles' details from their owner (as [`ClientMsg::VehicleDetails`]); the last one is
    /// kept for players who see the vehicle later.
    VehicleDetails(Vec<(u32, VehicleDetail)>),
    /// Another player's carried weapons (as [`ClientMsg::Loadout`]); kept for late joiners.
    Loadout { player: u16, weapons: Vec<u32> },
    /// An armed ped's owner says what it does (as [`ClientMsg::EntityCombat`]).
    EntityCombat(EntityCombat),
    /// A shared NPC's outfit asset (as [`ClientMsg::EntityOutfit`]).
    EntityOutfit { entity: u32, outfit: [u32; 3] },
}

fn write_look(w: &mut Writer, model: u64, items: &[u64]) {
    w.u64(model).var(items.len().min(MAX_LOOK_ITEMS) as u64);
    for k in items.iter().take(MAX_LOOK_ITEMS) {
        w.u64(*k);
    }
}

fn read_look(r: &mut Reader) -> Result<(u64, Vec<u64>)> {
    let model = r.u64()?;
    let n = r.list_len()?;
    if n > MAX_LOOK_ITEMS {
        return Err(DecodeError::TooLong(n));
    }
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        items.push(r.u64()?);
    }
    Ok((model, items))
}

fn write_loadout(w: &mut Writer, weapons: &[u32]) {
    w.var(weapons.len().min(MAX_LOADOUT) as u64);
    for h in weapons.iter().take(MAX_LOADOUT) {
        w.u32(*h);
    }
}

fn read_loadout(r: &mut Reader) -> Result<Vec<u32>> {
    let n = r.list_len()?;
    if n > MAX_LOADOUT {
        return Err(DecodeError::TooLong(n));
    }
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(r.u32()?);
    }
    Ok(v)
}

fn write_states(w: &mut Writer, s: &[(u32, EntityState)]) {
    w.var(s.len() as u64);
    for (id, st) in s {
        w.var(u64::from(*id));
        st.write(w);
    }
}

fn read_states(r: &mut Reader) -> Result<Vec<(u32, EntityState)>> {
    let n = r.list_len()?;
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push((r.var()? as u32, EntityState::read(r)?));
    }
    Ok(v)
}

fn hash16(r: &mut Reader) -> Result<[u8; 16]> {
    let mut h = [0u8; 16];
    h.copy_from_slice(r.take(16)?);
    Ok(h)
}

impl ClientMsg {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            ClientMsg::Hello { proto, name, build, password } => {
                w.u8(0).u16(*proto).str(name).str(build).str(password);
            }
            ClientMsg::ResourcesReady { manifest } => {
                w.u8(1);
                w.buf.extend_from_slice(manifest);
            }
            ClientMsg::RequestFile { resource, path } => {
                w.u8(2).str(resource).str(path);
            }
            ClientMsg::State(s) => {
                w.u8(3);
                s.write(&mut w);
            }
            ClientMsg::Event { name, payload } => {
                w.u8(4).str(name).bytes(payload);
            }
            ClientMsg::StateBag { bag, key, value, replicated } => {
                w.u8(5);
                bag.write(&mut w);
                w.str(key).bytes(value).bool(*replicated);
            }
            ClientMsg::EntityCreate { local_id, kind, model, pos, heading, population } => {
                w.u8(6).var(u64::from(*local_id)).u8(*kind as u8).u64(*model).vec3(*pos).f32(*heading).bool(*population);
            }
            ClientMsg::EntityDelete { net_id } => {
                w.u8(7).var(u64::from(*net_id));
            }
            ClientMsg::EntityStates(s) => {
                w.u8(8);
                write_states(&mut w, s);
            }
            ClientMsg::Command { line } => {
                w.u8(9).str(line);
            }
            ClientMsg::Chat { text } => {
                w.u8(10).str(text);
            }
            ClientMsg::Bye => {
                w.u8(11);
            }
            ClientMsg::Shot { from, to, weapon } => {
                w.u8(12).vec3(*from).vec3(*to).u32(*weapon);
            }
            ClientMsg::Damage { victim, amount, weapon } => {
                w.u8(13);
                victim.write(&mut w);
                w.u16(*amount).u32(*weapon);
            }
            ClientMsg::Prefs { population_priority, world_sync } => {
                w.u8(14).u8(*population_priority).bool(*world_sync);
            }
            ClientMsg::World(st) => {
                w.u8(15);
                st.write(&mut w);
            }
            ClientMsg::Look { model, items } => {
                w.u8(16);
                write_look(&mut w, *model, items);
            }
            ClientMsg::VehicleDetails(d) => {
                w.u8(17);
                write_details(&mut w, d);
            }
            ClientMsg::Coop { to, msg } => {
                w.u8(18).u16(*to);
                msg.write(&mut w);
            }
            ClientMsg::Loadout { weapons } => {
                w.u8(19);
                write_loadout(&mut w, weapons);
            }
            ClientMsg::EntityCombat(c) => {
                w.u8(20);
                c.write(&mut w);
            }
            ClientMsg::EntityOutfit { entity, outfit } => {
                w.u8(21).var(u64::from(*entity)).u32(outfit[0]).u32(outfit[1]).u32(outfit[2]);
            }
        }
        w.into_inner()
    }

    pub fn decode(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        let m = match r.u8()? {
            0 => ClientMsg::Hello { proto: r.u16()?, name: r.str()?, build: r.str()?, password: r.str()? },
            1 => ClientMsg::ResourcesReady { manifest: hash16(&mut r)? },
            2 => ClientMsg::RequestFile { resource: r.str()?, path: r.str()? },
            3 => ClientMsg::State(PlayerState::read(&mut r)?),
            4 => ClientMsg::Event { name: r.str()?, payload: r.bytes()? },
            5 => ClientMsg::StateBag { bag: BagId::read(&mut r)?, key: r.str()?, value: r.bytes()?, replicated: r.bool()? },
            6 => ClientMsg::EntityCreate {
                local_id: r.var()? as u32,
                kind: EntityKind::from_u8(r.u8()?)?,
                model: r.u64()?,
                pos: finite3(r.vec3()?),
                heading: finite(r.f32()?),
                population: r.bool()?,
            },
            7 => ClientMsg::EntityDelete { net_id: r.var()? as u32 },
            8 => ClientMsg::EntityStates(read_states(&mut r)?),
            9 => ClientMsg::Command { line: r.str()? },
            10 => ClientMsg::Chat { text: r.str()? },
            11 => ClientMsg::Bye,
            12 => ClientMsg::Shot { from: finite3(r.vec3()?), to: finite3(r.vec3()?), weapon: r.u32()? },
            13 => ClientMsg::Damage { victim: Victim::read(&mut r)?, amount: r.u16()?, weapon: r.u32()? },
            14 => ClientMsg::Prefs { population_priority: r.u8()?, world_sync: r.bool()? },
            15 => ClientMsg::World(WorldState::read(&mut r)?),
            16 => {
                let (model, items) = read_look(&mut r)?;
                ClientMsg::Look { model, items }
            }
            17 => ClientMsg::VehicleDetails(read_details(&mut r)?),
            18 => ClientMsg::Coop { to: r.u16()?, msg: CoopMsg::read(&mut r)? },
            19 => ClientMsg::Loadout { weapons: read_loadout(&mut r)? },
            20 => ClientMsg::EntityCombat(EntityCombat::read(&mut r)?),
            21 => ClientMsg::EntityOutfit { entity: r.var()? as u32, outfit: [r.u32()?, r.u32()?, r.u32()?] },
            t => return Err(DecodeError::BadTag("client message", u64::from(t))),
        };
        r.finish()?;
        Ok(m)
    }
}

impl ServerMsg {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            ServerMsg::Welcome { proto, player_id, server_name, max_clients, resources, manifest } => {
                w.u8(0).u16(*proto).u16(*player_id).str(server_name).u16(*max_clients).var(resources.len() as u64);
                for r in resources {
                    r.write(&mut w);
                }
                w.buf.extend_from_slice(manifest);
            }
            ServerMsg::Reject { reason } => {
                w.u8(1).str(reason);
            }
            ServerMsg::FileChunk { resource, path, offset, total, data } => {
                w.u8(2).str(resource).str(path).u32(*offset).u32(*total).bytes(data);
            }
            ServerMsg::Ready => {
                w.u8(3);
            }
            ServerMsg::PlayerJoined { id, name } => {
                w.u8(4).u16(*id).str(name);
            }
            ServerMsg::PlayerLeft { id, reason } => {
                w.u8(5).u16(*id).str(reason);
            }
            ServerMsg::Snapshot { time_ms, players } => {
                w.u8(6).u32(*time_ms).var(players.len() as u64);
                for (id, s) in players {
                    w.u16(*id);
                    s.write(&mut w);
                }
            }
            ServerMsg::Event { name, payload, source } => {
                w.u8(7).str(name).bytes(payload).u16(*source);
            }
            ServerMsg::StateBag { bag, key, value } => {
                w.u8(8);
                bag.write(&mut w);
                w.str(key).bytes(value);
            }
            ServerMsg::EntityCreated { net_id, owner, kind, model, pos, heading, local_id } => {
                w.u8(9).var(u64::from(*net_id)).u16(*owner).u8(*kind as u8).u64(*model).vec3(*pos).f32(*heading);
                w.var(u64::from(*local_id));
            }
            ServerMsg::EntityDeleted { net_id } => {
                w.u8(10).var(u64::from(*net_id));
            }
            ServerMsg::EntityOwner { net_id, owner } => {
                w.u8(11).var(u64::from(*net_id)).u16(*owner);
            }
            ServerMsg::EntityStates(s) => {
                w.u8(12);
                write_states(&mut w, s);
            }
            ServerMsg::ChatLine { author, text, rgb } => {
                w.u8(13).str(author).str(text).u32(*rgb);
            }
            ServerMsg::ResourceStart(info) => {
                w.u8(14);
                info.write(&mut w);
            }
            ServerMsg::ResourceStop { name } => {
                w.u8(15).str(name);
            }
            ServerMsg::Kick { reason } => {
                w.u8(16).str(reason);
            }
            ServerMsg::Shot { player, from, to, weapon } => {
                w.u8(17).u16(*player).vec3(*from).vec3(*to).u32(*weapon);
            }
            ServerMsg::Damage { attacker, victim, amount, weapon } => {
                w.u8(18).u16(*attacker);
                victim.write(&mut w);
                w.u16(*amount).u32(*weapon);
            }
            ServerMsg::Population { host, followers } => {
                w.u8(19).u16(*host).var(followers.len() as u64);
                for f in followers {
                    w.u16(*f);
                }
            }
            ServerMsg::World { source, state, transition, forced } => {
                w.u8(20).u16(*source).bool(state.is_some());
                if let Some(st) = state {
                    st.write(&mut w);
                }
                w.f32(*transition).bool(*forced);
            }
            ServerMsg::Look { player, model, items } => {
                w.u8(21).u16(*player);
                write_look(&mut w, *model, items);
            }
            ServerMsg::VehicleDetails(d) => {
                w.u8(22);
                write_details(&mut w, d);
            }
            ServerMsg::Coop { from, msg } => {
                w.u8(23).u16(*from);
                msg.write(&mut w);
            }
            ServerMsg::Loadout { player, weapons } => {
                w.u8(24).u16(*player);
                write_loadout(&mut w, weapons);
            }
            ServerMsg::EntityCombat(c) => {
                w.u8(25);
                c.write(&mut w);
            }
            ServerMsg::EntityOutfit { entity, outfit } => {
                w.u8(26).var(u64::from(*entity)).u32(outfit[0]).u32(outfit[1]).u32(outfit[2]);
            }
        }
        w.into_inner()
    }

    pub fn decode(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        let m = match r.u8()? {
            0 => {
                let (proto, player_id, server_name, max_clients) = (r.u16()?, r.u16()?, r.str()?, r.u16()?);
                let n = r.list_len()?;
                let mut resources = Vec::with_capacity(n);
                for _ in 0..n {
                    resources.push(ResourceInfo::read(&mut r)?);
                }
                ServerMsg::Welcome { proto, player_id, server_name, max_clients, resources, manifest: hash16(&mut r)? }
            }
            1 => ServerMsg::Reject { reason: r.str()? },
            2 => ServerMsg::FileChunk { resource: r.str()?, path: r.str()?, offset: r.u32()?, total: r.u32()?, data: r.bytes()? },
            3 => ServerMsg::Ready,
            4 => ServerMsg::PlayerJoined { id: r.u16()?, name: r.str()? },
            5 => ServerMsg::PlayerLeft { id: r.u16()?, reason: r.str()? },
            6 => {
                let time_ms = r.u32()?;
                let n = r.list_len()?;
                let mut players = Vec::with_capacity(n);
                for _ in 0..n {
                    players.push((r.u16()?, PlayerState::read(&mut r)?));
                }
                ServerMsg::Snapshot { time_ms, players }
            }
            7 => ServerMsg::Event { name: r.str()?, payload: r.bytes()?, source: r.u16()? },
            8 => ServerMsg::StateBag { bag: BagId::read(&mut r)?, key: r.str()?, value: r.bytes()? },
            9 => ServerMsg::EntityCreated {
                net_id: r.var()? as u32,
                owner: r.u16()?,
                kind: EntityKind::from_u8(r.u8()?)?,
                model: r.u64()?,
                pos: finite3(r.vec3()?),
                heading: finite(r.f32()?),
                local_id: r.var()? as u32,
            },
            10 => ServerMsg::EntityDeleted { net_id: r.var()? as u32 },
            11 => ServerMsg::EntityOwner { net_id: r.var()? as u32, owner: r.u16()? },
            12 => ServerMsg::EntityStates(read_states(&mut r)?),
            13 => ServerMsg::ChatLine { author: r.str()?, text: r.str()?, rgb: r.u32()? },
            14 => ServerMsg::ResourceStart(ResourceInfo::read(&mut r)?),
            15 => ServerMsg::ResourceStop { name: r.str()? },
            16 => ServerMsg::Kick { reason: r.str()? },
            17 => ServerMsg::Shot { player: r.u16()?, from: finite3(r.vec3()?), to: finite3(r.vec3()?), weapon: r.u32()? },
            18 => ServerMsg::Damage { attacker: r.u16()?, victim: Victim::read(&mut r)?, amount: r.u16()?, weapon: r.u32()? },
            19 => {
                let host = r.u16()?;
                let n = r.list_len()?;
                let mut followers = Vec::with_capacity(n);
                for _ in 0..n {
                    followers.push(r.u16()?);
                }
                ServerMsg::Population { host, followers }
            }
            20 => {
                let source = r.u16()?;
                let state = if r.bool()? { Some(WorldState::read(&mut r)?) } else { None };
                let transition = finite(r.f32()?).clamp(0.0, 600.0);
                ServerMsg::World { source, state, transition, forced: r.bool()? }
            }
            21 => {
                let player = r.u16()?;
                let (model, items) = read_look(&mut r)?;
                ServerMsg::Look { player, model, items }
            }
            22 => ServerMsg::VehicleDetails(read_details(&mut r)?),
            23 => ServerMsg::Coop { from: r.u16()?, msg: CoopMsg::read(&mut r)? },
            24 => ServerMsg::Loadout { player: r.u16()?, weapons: read_loadout(&mut r)? },
            25 => ServerMsg::EntityCombat(EntityCombat::read(&mut r)?),
            26 => ServerMsg::EntityOutfit { entity: r.var()? as u32, outfit: [r.u32()?, r.u32()?, r.u32()?] },
            t => return Err(DecodeError::BadTag("server message", u64::from(t))),
        };
        r.finish()?;
        Ok(m)
    }
}
