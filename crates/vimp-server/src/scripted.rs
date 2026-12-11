//! Resources on the server: vimp-script's runtime behind the server core's [`Scripts`] trait,
//! with FiveM's server functions (GetPlayers, DropPlayer, CreateVehicle, convars...) and the
//! resource console commands (ensure, start, stop, restart, refresh, set...).
//!
//! Script handles on the server: a networked entity's handle is its net id; a player's ped is
//! `PLAYER_PED + id` (players' peds are not networked entities in vimp).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use vimp_proto::model::parse_model;
use vimp_proto::{BagId, EntityKind, ResourceInfo, SERVER_ID, ServerMsg, Value};
use vimp_script::{DirFiles, Files, Host, Runtime, Side};

use crate::acl::Acl;
use crate::config::split;
use crate::server::{Scripts, Shared, Verdict};
use crate::world::{Target, World};

pub const PLAYER_PED: i64 = 1 << 32;
/// Replicated convars travel in the global bag under this prefix.
pub const CONVAR_KEY: &str = "__convar:";

/// The server side of the script runtime.
pub struct ServerHost {
    pub world: Shared,
    pub acl: Rc<RefCell<Acl>>,
}

const FUNCS: &[&str] = &[
    "GetPlayers",
    "GetNumPlayerIndices",
    "GetPlayerFromIndex",
    "GetPlayerName",
    "GetPlayerPed",
    "GetPlayerEndpoint",
    "GetPlayerPing",
    "GetPlayerLastMsg",
    "GetPlayerIdentifiers",
    "GetNumPlayerIdentifiers",
    "GetPlayerIdentifier",
    "GetPlayerIdentifierByType",
    "DoesPlayerExist",
    "DropPlayer",
    "GetConvar",
    "GetConvarInt",
    "SetConvar",
    "SetConvarReplicated",
    "SetConvarServerInfo",
    "GetEntityCoords",
    "GetEntityHeading",
    "GetEntityModel",
    "GetEntityType",
    "GetEntityVelocity",
    "DoesEntityExist",
    "DeleteEntity",
    "SetEntityCoords",
    "CreateVehicle",
    "CreateVehicleServerSetter",
    "CreatePed",
    "CreateObject",
    "CreateObjectNoOffset",
    "NetworkGetNetworkIdFromEntity",
    "NetworkGetEntityFromNetworkId",
    "NetworkGetEntityOwner",
    "GetVehiclePedIsIn",
    "GetAllVehicles",
    "GetAllPeds",
    "GetAllObjects",
    "IsPlayerAceAllowed",
    "IsPrincipalAceAllowed",
    "ExecuteCommand",
    "GetHostId",
    "GetGameBuildNumber",
    "PerformHttpRequest",
    "SetWorldWeather",
    "GetWorldWeather",
    "SetWorldClock",
    "GetWorldClock",
    "FreezeWorldClock",
    "IsWorldClockFrozen",
    "GetWorldSyncSource",
];

/// Arguments with vectors spread into numbers (`CreateVehicle(m, coords, h)` works like
/// `CreateVehicle(m, x, y, z, h)`).
fn flat(args: Vec<Value>) -> Vec<Value> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        match a.get("__vec") {
            Some(Value::Array(c)) => out.extend(c.iter().cloned()),
            _ => out.push(a),
        }
    }
    out
}

fn int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Int(i)) => *i,
        Some(Value::Float(f)) => *f as i64,
        Some(Value::Str(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

fn num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Int(i)) => *i as f64,
        Some(Value::Float(f)) => *f,
        Some(Value::Str(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::Str(s)) => s.clone(),
        Some(Value::Int(i)) => i.to_string(),
        Some(Value::Float(f)) => f.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn vec3(p: [f32; 3]) -> Value {
    Value::Map(vec![(Value::str("__vec"), Value::Array(p.iter().map(|c| Value::Float(f64::from(*c))).collect()))])
}

/// Script headings are degrees (0..360); the game's are radians.
pub fn deg(rad: f32) -> f64 {
    f64::from(rad.to_degrees()).rem_euclid(360.0)
}

pub fn rad(deg: f64) -> f32 {
    deg.to_radians() as f32
}

fn model_of(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Str(s)) => parse_model(s),
        Some(Value::Int(i)) => *i as u64,
        Some(Value::Float(f)) => *f as i64 as u64,
        _ => 0,
    }
}

impl ServerHost {
    fn player_of(&self, v: Option<&Value>) -> Option<u16> {
        let id = int(v);
        let id = if id >= PLAYER_PED { id - PLAYER_PED } else { id };
        let id = u16::try_from(id).ok()?;
        self.world.borrow().players.contains_key(&id).then_some(id)
    }

    /// The identifiers FiveM scripts look for. vimp has no accounts: `ip:` and `name:`
    /// (`license:` is a hash of the name, stable across sessions but not proof of anything).
    pub fn identifiers(w: &World, id: u16) -> Vec<String> {
        let Some(p) = w.players.get(&id) else { return Vec::new() };
        let ip = p.endpoint.rsplit_once(':').map_or(p.endpoint.as_str(), |(h, _)| h).trim_matches(['[', ']']);
        let license = vimp_proto::file_hash(p.name.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>();
        vec![format!("license:{license}"), format!("ip:{ip}"), format!("name:{}", p.name)]
    }

    pub fn principals(w: &World, id: u16) -> Vec<String> {
        let mut v = vec![format!("player.{id}")];
        v.extend(Self::identifiers(w, id).into_iter().map(|i| format!("identifier.{i}")));
        v
    }

    fn create(&self, kind: EntityKind, a: &[Value]) -> Vec<Value> {
        let model = model_of(a.first());
        if model == 0 {
            return vec![Value::Int(0)];
        }
        let pos = [num(a.get(1)) as f32, num(a.get(2)) as f32, num(a.get(3)) as f32];
        let heading = if kind == EntityKind::Object { 0.0 } else { rad(num(a.get(4))) };
        let mut w = self.world.borrow_mut();
        let id = w.create_entity(kind, model, pos, heading, None, SERVER_ID);
        let e = w.entities[&id].clone();
        w.send(Target::All, World::entity_created_msg(&e, 0));
        vec![Value::Int(i64::from(id))]
    }
}

impl Host for ServerHost {
    fn side(&self) -> Side {
        Side::Server
    }
    fn now_ms(&self) -> u64 {
        self.world.borrow().now_ms
    }
    fn print(&self, resource: &str, text: &str) {
        self.world.borrow_mut().print(format!("[{resource}] {text}"));
    }
    fn net_event(&self, target: i64, name: &str, payload: Vec<u8>) {
        let mut w = self.world.borrow_mut();
        let msg = ServerMsg::Event { name: name.to_string(), payload, source: SERVER_ID };
        if target == -1 {
            w.send(Target::All, msg);
        } else if let Ok(id) = u16::try_from(target)
            && w.is_active(id)
        {
            w.send(Target::One(id), msg);
        }
    }
    fn bag_get(&self, bag: BagId, key: &str) -> Option<Value> {
        self.world.borrow().bag_get(bag, key).map(|e| e.value.clone())
    }
    fn bag_set(&self, bag: BagId, key: &str, value: Value, replicated: bool) -> Result<(), String> {
        self.world.borrow_mut().bag_set(bag, key, value, replicated, SERVER_ID);
        Ok(())
    }
    fn functions(&self) -> Vec<&'static str> {
        FUNCS.to_vec()
    }
    fn ace_allowed(&self, source: i64, object: &str) -> bool {
        if source <= 0 {
            return true;
        }
        let Ok(id) = u16::try_from(source) else { return false };
        let principals = Self::principals(&self.world.borrow(), id);
        self.acl.borrow().allowed(&principals, object)
    }

    fn call(&self, name: &str, args: Vec<Value>, resource: &str) -> Result<Vec<Value>, String> {
        let a = flat(args);
        let one = |v: Value| Ok(vec![v]);
        match name {
            // Time and weather sync (vimp's; FiveM leaves it to resources such as vSync). The
            // weather is a name (`RAIN`) or a hash; a change takes `transition` seconds elsewhere.
            "SetWorldWeather" => {
                let h = match a.first() {
                    Some(Value::Str(t)) => vimp_proto::weather::parse(t),
                    v => int(v) as u32,
                };
                let mut w = self.world.borrow_mut();
                if h == 0 || w.sync.mode == crate::worldsync::WorldMode::Off {
                    return one(Value::Bool(false));
                }
                let now = w.now_ms;
                let t = a.get(1).map(|v| num(Some(v)) as f32);
                w.sync.set_weather(h, t, now);
                one(Value::Bool(true))
            }
            "GetWorldWeather" => {
                let w = self.world.borrow();
                one(w.sync.state.map_or(Value::Nil, |s| Value::str(vimp_proto::weather::name(s.weather))))
            }
            "SetWorldClock" => {
                let (h, m, s) = (int(a.first()), int(a.get(1)), int(a.get(2)));
                let mut w = self.world.borrow_mut();
                if !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..60).contains(&s) || w.sync.mode == crate::worldsync::WorldMode::Off {
                    return one(Value::Bool(false));
                }
                let now = w.now_ms;
                w.sync.set_clock(h as u32, m as u32, s as u32, now);
                one(Value::Bool(true))
            }
            "GetWorldClock" => {
                let w = self.world.borrow();
                Ok(match w.sync.state {
                    Some(s) => vec![Value::Int(i64::from(s.hours)), Value::Int(i64::from(s.minutes)), Value::Int(i64::from(s.seconds))],
                    None => vec![Value::Nil],
                })
            }
            "FreezeWorldClock" => {
                let on = match a.first() {
                    None | Some(Value::Nil) => true,
                    Some(Value::Bool(b)) => *b,
                    v => int(v) != 0,
                };
                let mut w = self.world.borrow_mut();
                if w.sync.mode == crate::worldsync::WorldMode::Off {
                    return one(Value::Bool(false));
                }
                let now = w.now_ms;
                w.sync.set_paused(on, now);
                one(Value::Bool(true))
            }
            "IsWorldClockFrozen" => one(Value::Bool(self.world.borrow().sync.state.is_some_and(|s| s.paused))),
            // The player whose game time and weather come from (-1: the server's own, or none).
            "GetWorldSyncSource" => {
                let src = self.world.borrow().sync.source;
                one(if src == SERVER_ID { Value::Int(-1) } else { Value::str(src.to_string()) })
            }
            "GetPlayers" => {
                let w = self.world.borrow();
                one(Value::Array(w.active().map(|p| Value::str(p.id.to_string())).collect()))
            }
            "GetNumPlayerIndices" => one(Value::Int(self.world.borrow().active().count() as i64)),
            "GetPlayerFromIndex" => {
                let w = self.world.borrow();
                let i = int(a.first());
                let p = usize::try_from(i).ok().and_then(|i| w.active().nth(i)).map(|p| p.id.to_string());
                one(p.map_or(Value::Nil, Value::str))
            }
            "GetPlayerName" => {
                let n = self.player_of(a.first()).and_then(|id| self.world.borrow().players.get(&id).map(|p| p.name.clone()));
                one(n.map_or(Value::Nil, Value::str))
            }
            "GetPlayerPed" => one(Value::Int(self.player_of(a.first()).map_or(0, |id| PLAYER_PED + i64::from(id)))),
            "GetPlayerEndpoint" => {
                let e = self.player_of(a.first()).and_then(|id| self.world.borrow().players.get(&id).map(|p| p.endpoint.clone()));
                one(e.map_or(Value::Nil, Value::str))
            }
            "GetPlayerPing" | "GetPlayerLastMsg" => {
                // The core keeps pings; scripts see the time since the last state for LastMsg.
                let w = self.world.borrow();
                let v = self.player_of(a.first()).and_then(|id| w.players.get(&id)).map_or(0, |p| {
                    if name == "GetPlayerLastMsg" { w.now_ms.saturating_sub(p.last_state_ms) as i64 } else { 0 }
                });
                one(Value::Int(v))
            }
            "GetPlayerIdentifiers" => {
                let ids = self.player_of(a.first()).map(|id| Self::identifiers(&self.world.borrow(), id)).unwrap_or_default();
                one(Value::Array(ids.into_iter().map(Value::Str).collect()))
            }
            "GetNumPlayerIdentifiers" => {
                let n = self.player_of(a.first()).map_or(0, |id| Self::identifiers(&self.world.borrow(), id).len());
                one(Value::Int(n as i64))
            }
            "GetPlayerIdentifier" => {
                let ids = self.player_of(a.first()).map(|id| Self::identifiers(&self.world.borrow(), id)).unwrap_or_default();
                let i = usize::try_from(int(a.get(1))).unwrap_or(usize::MAX);
                one(ids.get(i).cloned().map_or(Value::Nil, Value::Str))
            }
            "GetPlayerIdentifierByType" => {
                let ids = self.player_of(a.first()).map(|id| Self::identifiers(&self.world.borrow(), id)).unwrap_or_default();
                let t = format!("{}:", text(a.get(1)));
                one(ids.into_iter().find(|i| i.starts_with(&t)).map_or(Value::Nil, Value::Str))
            }
            "DoesPlayerExist" => one(Value::Bool(self.player_of(a.first()).is_some())),
            "DropPlayer" => {
                if let Some(id) = self.player_of(a.first()) {
                    let reason = text(a.get(1));
                    self.world.borrow_mut().drops.push((id, if reason.is_empty() { "dropped".into() } else { reason }));
                }
                Ok(vec![])
            }
            "GetConvar" => {
                let v = self.world.borrow().convar(&text(a.first())).map(str::to_string);
                one(Value::Str(v.unwrap_or_else(|| text(a.get(1)))))
            }
            "GetConvarInt" => {
                let v = self.world.borrow().convar(&text(a.first())).and_then(|s| s.trim().parse::<i64>().ok());
                one(Value::Int(v.unwrap_or_else(|| int(a.get(1)))))
            }
            "SetConvar" | "SetConvarReplicated" | "SetConvarServerInfo" => {
                let (k, v) = (text(a.first()), text(a.get(1)));
                set_convar(&self.world, &k, &v, name == "SetConvarServerInfo", name == "SetConvarReplicated");
                Ok(vec![])
            }
            "GetEntityCoords" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let p = if h >= PLAYER_PED {
                    u16::try_from(h - PLAYER_PED).ok().and_then(|id| w.player_pos(id))
                } else {
                    u32::try_from(h).ok().and_then(|n| w.entities.get(&n)).map(|e| e.state.pos)
                };
                one(vec3(p.unwrap_or([0.0; 3])))
            }
            "GetEntityHeading" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let r = if h >= PLAYER_PED {
                    u16::try_from(h - PLAYER_PED).ok().and_then(|id| w.players.get(&id)).and_then(|p| p.state).map(|s| s.heading)
                } else {
                    u32::try_from(h).ok().and_then(|n| w.entities.get(&n)).map(|e| e.heading)
                };
                one(Value::Float(r.map_or(0.0, deg)))
            }
            "GetEntityVelocity" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let v = if h >= PLAYER_PED {
                    u16::try_from(h - PLAYER_PED).ok().and_then(|id| w.players.get(&id)).and_then(|p| p.state).map(|s| s.vel)
                } else {
                    u32::try_from(h).ok().and_then(|n| w.entities.get(&n)).map(|e| e.state.vel)
                };
                one(vec3(v.unwrap_or([0.0; 3])))
            }
            "GetEntityModel" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let m = if h >= PLAYER_PED {
                    u16::try_from(h - PLAYER_PED).ok().and_then(|id| w.players.get(&id)).and_then(|p| p.state).map(|s| s.model)
                } else {
                    u32::try_from(h).ok().and_then(|n| w.entities.get(&n)).map(|e| e.model)
                };
                one(Value::Int(m.unwrap_or(0) as i64))
            }
            "GetEntityType" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let t = if h >= PLAYER_PED {
                    if u16::try_from(h - PLAYER_PED).is_ok_and(|id| w.players.contains_key(&id)) { 1 } else { 0 }
                } else {
                    u32::try_from(h).ok().and_then(|n| w.entities.get(&n)).map_or(0, |e| match e.kind {
                        EntityKind::Ped => 1,
                        EntityKind::Vehicle => 2,
                        EntityKind::Object => 3,
                    })
                };
                one(Value::Int(t))
            }
            "DoesEntityExist" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let e = if h >= PLAYER_PED {
                    u16::try_from(h - PLAYER_PED).is_ok_and(|id| w.players.contains_key(&id))
                } else {
                    u32::try_from(h).is_ok_and(|n| w.entities.contains_key(&n))
                };
                one(Value::Bool(e))
            }
            "DeleteEntity" => {
                if let Ok(n) = u32::try_from(int(a.first())) {
                    self.world.borrow_mut().delete_entity(n);
                }
                Ok(vec![])
            }
            "SetEntityCoords" => {
                let h = int(a.first());
                let pos = [num(a.get(1)) as f32, num(a.get(2)) as f32, num(a.get(3)) as f32];
                let mut w = self.world.borrow_mut();
                if h >= PLAYER_PED {
                    if let Ok(id) = u16::try_from(h - PLAYER_PED)
                        && w.is_active(id)
                    {
                        let payload = Value::Array(pos.iter().map(|c| Value::Float(f64::from(*c))).collect()).to_msgpack();
                        w.send(Target::One(id), ServerMsg::Event { name: "__vimp:teleport".into(), payload, source: SERVER_ID });
                    }
                } else if let Ok(n) = u32::try_from(h)
                    && let Some(e) = w.entities.get_mut(&n)
                {
                    // The owner streams its own copy; a moved entity goes to the server until
                    // the ownership pass picks someone near the new spot.
                    e.state.pos = pos;
                    e.owner = SERVER_ID;
                    let st = e.state;
                    w.send(Target::All, ServerMsg::EntityOwner { net_id: n, owner: SERVER_ID });
                    w.send(Target::All, ServerMsg::EntityStates(vec![(n, st)]));
                }
                Ok(vec![])
            }
            "CreateVehicle" | "CreateVehicleServerSetter" => {
                // ServerSetter takes (model, type, x, y, z, heading).
                if name == "CreateVehicleServerSetter" && a.len() >= 6 {
                    let mut b = a.clone();
                    b.remove(1);
                    return Ok(self.create(EntityKind::Vehicle, &b));
                }
                Ok(self.create(EntityKind::Vehicle, &a))
            }
            "CreatePed" => {
                // FiveM: CreatePed(pedType, model, x, y, z, heading, ...).
                let b: Vec<Value> = if a.len() >= 6 { a[1..].to_vec() } else { a.clone() };
                Ok(self.create(EntityKind::Ped, &b))
            }
            "CreateObject" | "CreateObjectNoOffset" => Ok(self.create(EntityKind::Object, &a)),
            "NetworkGetNetworkIdFromEntity" | "NetworkGetEntityFromNetworkId" => one(Value::Int(int(a.first()))),
            "NetworkGetEntityOwner" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let o = if h >= PLAYER_PED {
                    h - PLAYER_PED
                } else {
                    u32::try_from(h).ok().and_then(|n| w.entities.get(&n)).map_or(-1, |e| if e.owner == SERVER_ID { -1 } else { i64::from(e.owner) })
                };
                one(Value::Int(o))
            }
            "GetVehiclePedIsIn" => {
                let w = self.world.borrow();
                let h = int(a.first());
                let v = if h >= PLAYER_PED {
                    u16::try_from(h - PLAYER_PED).ok().and_then(|id| w.players.get(&id)).and_then(|p| p.state).map_or(0, |s| i64::from(s.vehicle))
                } else {
                    0
                };
                one(Value::Int(v))
            }
            "GetAllVehicles" | "GetAllPeds" | "GetAllObjects" => {
                let kind = match name {
                    "GetAllVehicles" => EntityKind::Vehicle,
                    "GetAllPeds" => EntityKind::Ped,
                    _ => EntityKind::Object,
                };
                let w = self.world.borrow();
                let mut v: Vec<Value> = w.entities.values().filter(|e| e.kind == kind).map(|e| Value::Int(i64::from(e.net_id))).collect();
                if kind == EntityKind::Ped {
                    v.extend(w.active().map(|p| Value::Int(PLAYER_PED + i64::from(p.id))));
                }
                one(Value::Array(v))
            }
            "IsPlayerAceAllowed" => {
                let src = int(a.first());
                one(Value::Bool(src > 0 && self.ace_allowed(src, &text(a.get(1)))))
            }
            "IsPrincipalAceAllowed" => one(Value::Bool(self.acl.borrow().allowed(&[text(a.first())], &text(a.get(1))))),
            "ExecuteCommand" => {
                self.world.borrow_mut().commands.push(text(a.first()));
                Ok(vec![])
            }
            "GetHostId" => one(Value::Int(0)),
            "GetGameBuildNumber" => one(Value::Int(0)),
            "PerformHttpRequest" => {
                self.print(resource, "PerformHttpRequest is not available in vimp (no HTTP client in the server)");
                Ok(vec![])
            }
            _ => Err(format!("{name}: not a server function")),
        }
    }
}

pub fn set_convar(world: &Shared, name: &str, value: &str, info: bool, replicated: bool) {
    let mut w = world.borrow_mut();
    w.set_convar(name, value, info, replicated);
    if name == "sv_hostname" {
        w.hostname = value.to_string();
    }
    if w.convars.get(name).is_some_and(|c| c.replicated) {
        w.bag_set(BagId::Global, &format!("{CONVAR_KEY}{name}"), Value::str(value), true, SERVER_ID);
    }
}

/// The server's resources and their console.
pub struct ResourceScripts {
    pub rt: Runtime,
    pub host: Rc<ServerHost>,
    /// Folders scanned for resources (`refresh` scans them again).
    pub roots: Vec<PathBuf>,
}

/// Finds resources under `dir`: a folder with an `fxmanifest.lua` (or `__resource.lua`) is
/// one; `[category]` folders are searched inside.
pub fn find_resources(dir: &Path, out: &mut Vec<(String, PathBuf)>, depth: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if name.starts_with('[') && name.ends_with(']') {
            if depth < 8 {
                find_resources(&p, out, depth + 1);
            }
        } else if p.join("fxmanifest.lua").is_file() || p.join("__resource.lua").is_file() {
            out.push((name, p));
        }
    }
}

impl ResourceScripts {
    pub fn new(world: Shared) -> Self {
        let host = Rc::new(ServerHost { world, acl: Rc::new(RefCell::new(Acl::default())) });
        let rt = Runtime::new(host.clone());
        Self { rt, host, roots: Vec::new() }
    }

    fn print(&self, line: impl Into<String>) {
        self.host.world.borrow_mut().print(line);
    }

    /// Adds a folder of resources; returns how many it holds.
    pub fn add_root(&mut self, dir: &Path) -> usize {
        if !self.roots.iter().any(|r| r == dir) {
            self.roots.push(dir.to_path_buf());
        }
        self.scan_root(dir)
    }

    fn scan_root(&self, dir: &Path) -> usize {
        let mut found = Vec::new();
        find_resources(dir, &mut found, 0);
        let n = found.len();
        for (name, path) in found {
            if let Err(e) = self.rt.add(&name, Rc::new(DirFiles::new(path))) {
                self.print(format!("resource {name}: {e}"));
            }
        }
        n
    }

    pub fn add(&self, name: &str, files: Rc<dyn Files>) -> Result<(), String> {
        self.rt.add(name, files)
    }

    /// Resource and config console commands; None if `cmd` is not one.
    fn builtin(&self, source: u16, words: &[String]) -> Option<()> {
        let cmd = words.first()?.to_ascii_lowercase();
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        let arg = |i: usize| args.get(i).copied().unwrap_or("");
        let resource_cmd = matches!(cmd.as_str(), "start" | "stop" | "ensure" | "restart" | "refresh" | "resources");
        let config_cmd = matches!(cmd.as_str(), "set" | "sets" | "setr" | "sv_hostname" | "add_ace" | "remove_ace" | "add_principal" | "remove_principal" | "exec");
        if !resource_cmd && !config_cmd {
            return None;
        }
        if source != 0 && !self.host.ace_allowed(i64::from(source), &format!("command.{cmd}")) {
            self.print(format!("access denied for command {cmd} (player {source})"));
            return Some(());
        }
        match cmd.as_str() {
            "start" => self.report(self.rt.start(arg(0)).map(|_| self.print(format!("started {}", arg(0))))),
            "stop" => self.report(self.rt.stop(arg(0)).map(|_| self.print(format!("stopped {}", arg(0))))),
            "ensure" => {
                let r = if self.rt.state(arg(0)) == Some(vimp_script::ResState::Started) { self.rt.restart(arg(0)) } else { self.rt.start(arg(0)) };
                self.report(r.map(|_| self.print(format!("ensured {}", arg(0)))));
            }
            "restart" => self.report(self.rt.restart(arg(0)).map(|_| self.print(format!("restarted {}", arg(0))))),
            "refresh" => {
                let roots = self.roots.clone();
                let n: usize = roots.iter().map(|r| self.scan_root(r)).sum();
                self.print(format!("found {n} resources"));
            }
            "resources" => {
                for n in self.rt.names() {
                    let s = self.rt.state(&n).map_or("?", |s| s.name());
                    self.print(format!("  {n} ({s})"));
                }
            }
            "set" | "sets" | "setr" => {
                if args.is_empty() {
                    self.print(format!("usage: {cmd} <name> <value>"));
                } else {
                    let value = args[1..].join(" ");
                    set_convar(&self.host.world, arg(0), &value, cmd == "sets", cmd == "setr");
                }
            }
            "sv_hostname" => set_convar(&self.host.world, "sv_hostname", &args.join(" "), true, false),
            "exec" => {
                let base = self.roots.first().and_then(|r| r.parent()).map(Path::to_path_buf).unwrap_or_default();
                match std::fs::read_to_string(base.join(arg(0))) {
                    Ok(t) => {
                        let mut w = self.host.world.borrow_mut();
                        w.commands.extend(t.lines().filter(|l| !split(l).is_empty()).map(str::to_string));
                    }
                    Err(e) => self.print(format!("exec {}: {e}", arg(0))),
                }
            }
            _ => {
                let r = self.host.acl.borrow_mut().command(&cmd, &args);
                if let Some(Err(e)) = r {
                    self.print(e);
                }
            }
        }
        Some(())
    }

    fn report(&self, r: Result<(), String>) {
        if let Err(e) = r {
            self.print(e);
        }
    }

    fn verdict(&self, id: u16) -> Verdict {
        let Some(d) = self.rt.deferral(id) else { return Verdict::Allow };
        if let Some(k) = d.kick {
            self.rt.forget_deferral(id);
            return Verdict::Reject(if k.is_empty() { "refused".into() } else { k });
        }
        match d.done {
            Some(r) if r.is_empty() => {
                self.rt.forget_deferral(id);
                Verdict::Allow
            }
            Some(r) => {
                self.rt.forget_deferral(id);
                Verdict::Reject(r)
            }
            None if d.deferred => Verdict::Wait,
            None => {
                self.rt.forget_deferral(id);
                Verdict::Allow
            }
        }
    }
}

impl Scripts for ResourceScripts {
    fn connecting(&mut self, _w: &Shared, id: u16, name: &str, _endpoint: &str) -> Verdict {
        self.rt.player_connecting(id, name);
        self.verdict(id)
    }
    fn poll_connecting(&mut self, _w: &Shared, id: u16) -> Verdict {
        self.verdict(id)
    }
    fn joined(&mut self, _w: &Shared, id: u16) {
        self.rt.dispatch_local("playerJoining", Value::Int(i64::from(id)), &[Value::Int(i64::from(id))]);
    }
    fn dropped(&mut self, _w: &Shared, id: u16, reason: &str) {
        self.rt.dispatch_local("playerDropped", Value::Int(i64::from(id)), &[Value::str(reason)]);
        self.rt.forget_deferral(id);
    }
    fn net_event(&mut self, _w: &Shared, source: u16, name: &str, payload: &[u8]) {
        self.rt.net_event(name, payload, i64::from(source));
    }
    fn command(&mut self, _w: &Shared, source: u16, line: &str) -> bool {
        let words = split(line);
        if words.is_empty() {
            return false;
        }
        if self.builtin(source, &words).is_some() {
            return true;
        }
        self.rt.command(i64::from(source), line)
    }
    fn chat(&mut self, _w: &Shared, source: u16, author: &str, text: &str) -> bool {
        let color = Value::Array(vec![Value::Int(255), Value::Int(255), Value::Int(255)]);
        self.rt.dispatch_local("chatMessage", Value::Int(i64::from(source)), &[Value::Int(i64::from(source)), Value::str(author), Value::str(text), color])
    }
    fn tick(&mut self, w: &Shared, _now_ms: u64) {
        let changes = std::mem::take(&mut w.borrow_mut().bag_changes);
        for c in changes {
            if c.key.starts_with(CONVAR_KEY) {
                continue;
            }
            self.rt.bag_changed(c.bag, &c.key, &c.value, c.replicated);
        }
        self.rt.tick();
    }
    fn client_resources(&self) -> Vec<ResourceInfo> {
        self.rt.client_resources()
    }
    fn client_file(&self, resource: &str, path: &str) -> Option<Vec<u8>> {
        // The server checks its advertised file list before reading. Rebuilding the list here
        // would scan the entire resource for each file and block the server during joins.
        self.rt.read_file(resource, path)
    }
    fn take_resource_changes(&mut self) -> Vec<ServerMsg> {
        let changes = self.rt.take_changes();
        if changes.is_empty() {
            return Vec::new();
        }
        let now = self.rt.client_resources();
        changes
            .into_iter()
            .filter_map(|(started, name)| {
                if started {
                    now.iter().find(|r| r.name == name).cloned().map(ServerMsg::ResourceStart)
                } else {
                    Some(ServerMsg::ResourceStop { name })
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_sync_functions() {
        let world: Shared = Rc::new(RefCell::new(World::new("t", 8)));
        world.borrow_mut().sync = crate::worldsync::WorldSync::new(crate::worldsync::WorldMode::Server);
        let h = ServerHost { world: world.clone(), acl: Rc::new(RefCell::new(Acl::default())) };
        let call = |name: &str, args: Vec<Value>| h.call(name, args, "demo").unwrap();
        assert_eq!(call("SetWorldWeather", vec![Value::str("rain"), Value::Float(5.0)]), vec![Value::Bool(true)]);
        assert_eq!(call("GetWorldWeather", vec![]), vec![Value::str("RAIN")]);
        assert_eq!(call("SetWorldClock", vec![Value::Int(21), Value::Int(30), Value::Int(0)]), vec![Value::Bool(true)]);
        assert_eq!(call("GetWorldClock", vec![]), vec![Value::Int(21), Value::Int(30), Value::Int(0)]);
        assert_eq!(call("SetWorldClock", vec![Value::Int(24)]), vec![Value::Bool(false)], "out of range");
        assert_eq!(call("FreezeWorldClock", vec![]), vec![Value::Bool(true)]);
        assert_eq!(call("IsWorldClockFrozen", vec![]), vec![Value::Bool(true)]);
        assert_eq!(call("GetWorldSyncSource", vec![]), vec![Value::Int(-1)]);
        let w = world.borrow();
        assert!(w.sync.forced && w.sync.dirty, "sent forced: the source's game applies it too");
        assert_eq!(w.sync.transition, 5.0);
    }
}
