//! Client resources: vimp-script's runtime behind the client core's [`ClientScripts`] trait,
//! with FiveM's client functions that need the core (players, net ids, networked spawns,
//! replicated convars, chat). Every other global name resolves to a game native by name
//! (from the native table vimp.asi loads), as FiveM's Lua does.

use std::cell::RefCell;
use std::rc::Rc;

use vimp_proto::model::parse_model;
use vimp_proto::{BagId, ClientMsg, EntityKind, Value};
use vimp_script::{Host, MemFiles, NativeTable, ResState, Runtime, Side};

use crate::client::{CShared, ClientScripts, LoadedResource, SharedGame};
use crate::world::ScriptRequest;

/// Replicated convars travel in the global bag under this prefix (the server's `setr`).
pub const CONVAR_KEY: &str = "__convar:";

pub struct ClientHost {
    pub world: CShared,
    pub game: SharedGame,
    pub natives: Option<Rc<NativeTable>>,
    /// ExecuteCommand lines, run after the current script call.
    pub commands: RefCell<Vec<String>>,
}

const FUNCS: &[&str] = &[
    "PlayerPedId",
    "PlayerId",
    "GetPlayerServerId",
    "GetPlayerFromServerId",
    "GetActivePlayers",
    "GetPlayerName",
    "GetPlayerPed",
    "NetworkIsPlayerActive",
    "NetworkGetNetworkIdFromEntity",
    "NetworkGetEntityFromNetworkId",
    "NetToVeh",
    "NetToPed",
    "NetToObj",
    "NetToEnt",
    "VehToNet",
    "PedToNet",
    "ObjToNet",
    "NetworkDoesNetworkIdExist",
    "NetworkDoesEntityExistWithNetworkId",
    "NetworkGetEntityOwner",
    "NetworkHasControlOfEntity",
    "GetConvar",
    "GetConvarInt",
    "CreateVehicle",
    "CreatePed",
    "CreateObject",
    "CreateObjectNoOffset",
    "DeleteEntity",
    "DeleteVehicle",
    "DeletePed",
    "DeleteObject",
    "DoesEntityExist",
    "GetEntityCoords",
    "SetEntityCoords",
    "SetEntityCoordsNoOffset",
    "GetEntityHeading",
    "GetEntityModel",
    "GetVehiclePedIsIn",
    "ExecuteCommand",
    "VimpAddChatLine",
    "VimpDisconnect",
];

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

fn truthy(v: Option<&Value>) -> bool {
    !matches!(v, None | Some(Value::Nil) | Some(Value::Bool(false)))
}

fn vec3(p: [f32; 3]) -> Value {
    Value::Map(vec![(Value::str("__vec"), Value::Array(p.iter().map(|c| Value::Float(f64::from(*c))).collect()))])
}

fn deg(rad: f32) -> f64 {
    f64::from(rad.to_degrees()).rem_euclid(360.0)
}

impl ClientHost {
    pub fn new(world: CShared, game: SharedGame, natives: Option<Rc<NativeTable>>) -> Self {
        Self { world, game, natives, commands: RefCell::new(Vec::new()) }
    }

    /// A player id argument: -1 (or the PlayerId() we hand out, our server id) is us.
    fn player(&self, v: Option<&Value>) -> Option<u16> {
        let w = self.world.borrow();
        let id = int(v);
        let id = if id == -1 { i64::from(w.me) } else { id };
        let id = u16::try_from(id).ok()?;
        (id == w.me || w.players.contains_key(&id)).then_some(id)
    }

    fn ped_of(&self, id: u16) -> i64 {
        let mut w = self.world.borrow_mut();
        let r = if id == w.me { w.local.map(|l| l.ped) } else { w.players.get(&id).and_then(|p| p.ped) };
        r.map_or(0, |r| w.handles.handle(r))
    }

    fn create(&self, kind: EntityKind, a: &[Value]) -> Vec<Value> {
        let model = match a.first() {
            Some(Value::Str(s)) => parse_model(s),
            Some(v) => int(Some(v)) as u64,
            None => 0,
        };
        if model == 0 {
            return vec![Value::Int(0)];
        }
        let pos = [num(a.get(1)) as f32, num(a.get(2)) as f32, num(a.get(3)) as f32];
        let (heading, networked) = if kind == EntityKind::Object {
            (0.0, truthy(a.get(4)))
        } else {
            (num(a.get(4)).to_radians() as f32, truthy(a.get(5)))
        };
        let mut w = self.world.borrow_mut();
        w.next_local_id = w.next_local_id.wrapping_add(1).max(1);
        let local_id = w.next_local_id;
        let h = w.handles.reserve();
        w.pending_handles.insert(local_id, h);
        w.requests.push(ScriptRequest::Create { kind, model, pos, heading, local_id, networked });
        vec![Value::Int(h)]
    }

    fn net_of(&self, h: i64) -> Option<u32> {
        let w = self.world.borrow();
        let r = w.handles.entity(h)?;
        w.net_id_of(r)
    }

    fn ent_of_net(&self, net: i64) -> i64 {
        let mut w = self.world.borrow_mut();
        let r = u32::try_from(net).ok().and_then(|n| w.entities.get(&n)).and_then(|e| e.game);
        r.map_or(0, |r| w.handles.handle(r))
    }
}

impl Host for ClientHost {
    fn side(&self) -> Side {
        Side::Client
    }
    fn now_ms(&self) -> u64 {
        self.world.borrow().now_ms
    }
    fn print(&self, resource: &str, text: &str) {
        let line = format!("[{resource}] {text}");
        match self.game.try_borrow_mut() {
            Ok(mut g) => g.log(&line),
            Err(_) => self.world.borrow_mut().print(line),
        }
    }
    fn net_event(&self, _target: i64, name: &str, payload: Vec<u8>) {
        self.world.borrow_mut().out.push(ClientMsg::Event { name: name.to_string(), payload });
    }
    fn bag_get(&self, bag: BagId, key: &str) -> Option<Value> {
        self.world.borrow().bag_get(bag, key).cloned()
    }
    fn bag_set(&self, bag: BagId, key: &str, value: Value, replicated: bool) -> Result<(), String> {
        let mut w = self.world.borrow_mut();
        let ok = match bag {
            BagId::Global => false,
            BagId::Player(id) => id == w.me,
            BagId::Entity(n) => w.entities.get(&n).is_some_and(|e| e.owner == w.me),
        };
        if !ok && replicated {
            return Err(format!("this client may not set {} (only its own player bag and entities it owns)", bag.name()));
        }
        w.bag_set(bag, key, value, replicated);
        Ok(())
    }
    fn functions(&self) -> Vec<&'static str> {
        FUNCS.to_vec()
    }
    fn local_player(&self) -> u16 {
        self.world.borrow().me
    }
    fn natives(&self) -> Option<Rc<NativeTable>> {
        self.natives.clone()
    }
    fn invoke(&self, hash: u64, cells: &[u64]) -> [u64; 4] {
        match self.game.try_borrow_mut() {
            Ok(mut g) => g.invoke(hash, cells),
            Err(_) => [0; 4],
        }
    }
    fn entity_ref(&self, handle: i64) -> Option<[u64; 2]> {
        self.world.borrow().handles.entity(handle)
    }
    fn entity_handle(&self, r: [u64; 2]) -> i64 {
        self.world.borrow_mut().handles.handle(r)
    }
    fn net_id_of(&self, handle: i64) -> i64 {
        self.net_of(handle).map_or(0, i64::from)
    }
    fn entity_of_net(&self, net: i64) -> i64 {
        self.ent_of_net(net)
    }

    fn call(&self, name: &str, args: Vec<Value>, _resource: &str) -> Result<Vec<Value>, String> {
        let a = flat(args);
        let one = |v: Value| Ok(vec![v]);
        match name {
            "PlayerPedId" => {
                let me = self.world.borrow().me;
                one(Value::Int(self.ped_of(me)))
            }
            // Player indices are server ids in vimp: one number per player everywhere.
            "PlayerId" => one(Value::Int(i64::from(self.world.borrow().me))),
            "GetPlayerServerId" | "GetPlayerFromServerId" => one(Value::Int(self.player(a.first()).map_or(-1, i64::from))),
            "GetActivePlayers" => {
                let w = self.world.borrow();
                let mut ids: Vec<Value> = vec![Value::Int(i64::from(w.me))];
                ids.extend(w.players.keys().filter(|id| **id != w.me).map(|id| Value::Int(i64::from(*id))));
                one(Value::Array(ids))
            }
            "GetPlayerName" => {
                let w = self.world.borrow();
                let id = self.player(a.first());
                let n = id.and_then(|id| w.players.get(&id).map(|p| p.name.clone()));
                one(n.map_or(Value::str("**Invalid**"), Value::Str))
            }
            "GetPlayerPed" => one(Value::Int(self.player(a.first()).map_or(0, |id| self.ped_of(id)))),
            "NetworkIsPlayerActive" => one(Value::Bool(self.player(a.first()).is_some())),
            "NetworkGetNetworkIdFromEntity" | "VehToNet" | "PedToNet" | "ObjToNet" => one(Value::Int(self.net_of(int(a.first())).map_or(0, i64::from))),
            "NetworkGetEntityFromNetworkId" | "NetToVeh" | "NetToPed" | "NetToObj" | "NetToEnt" => one(Value::Int(self.ent_of_net(int(a.first())))),
            "NetworkDoesNetworkIdExist" | "NetworkDoesEntityExistWithNetworkId" => {
                let n = u32::try_from(int(a.first())).unwrap_or(0);
                one(Value::Bool(self.world.borrow().entities.contains_key(&n)))
            }
            "NetworkGetEntityOwner" => {
                let w = self.world.borrow();
                let o = self.net_of(int(a.first())).and_then(|n| w.entities.get(&n)).map_or(-1, |e| i64::from(e.owner));
                one(Value::Int(o))
            }
            "NetworkHasControlOfEntity" => {
                let h = int(a.first());
                let w = self.world.borrow();
                let mine = match self.net_of(h).and_then(|n| w.entities.get(&n)) {
                    Some(e) => e.owner == w.me,
                    // Not networked: a local entity is ours.
                    None => w.handles.entity(h).is_some(),
                };
                one(Value::Bool(mine))
            }
            "GetConvar" | "GetConvarInt" => {
                let key = format!("{CONVAR_KEY}{}", text(a.first()));
                let v = self.world.borrow().bag_get(BagId::Global, &key).and_then(|v| v.as_str().map(str::to_string));
                if name == "GetConvarInt" {
                    one(Value::Int(v.and_then(|s| s.trim().parse().ok()).unwrap_or_else(|| int(a.get(1)))))
                } else {
                    one(Value::Str(v.unwrap_or_else(|| text(a.get(1)))))
                }
            }
            "CreateVehicle" => Ok(self.create(EntityKind::Vehicle, &a)),
            // FiveM: CreatePed(pedType, model, x, y, z, heading, isNetwork, ...).
            "CreatePed" => Ok(self.create(EntityKind::Ped, if a.len() >= 6 { &a[1..] } else { &a[..] })),
            "CreateObject" | "CreateObjectNoOffset" => Ok(self.create(EntityKind::Object, &a)),
            "DeleteEntity" | "DeleteVehicle" | "DeletePed" | "DeleteObject" => {
                let h = int(a.first());
                let r = self.world.borrow().handles.entity(h);
                if let Some(entity) = r {
                    self.world.borrow_mut().requests.push(ScriptRequest::Delete { entity });
                }
                Ok(vec![])
            }
            "DoesEntityExist" => {
                let r = self.world.borrow().handles.entity(int(a.first()));
                let e = r.is_some_and(|r| self.game.try_borrow_mut().map(|mut g| g.exists(r)).unwrap_or(false));
                one(Value::Bool(e))
            }
            "GetEntityCoords" => {
                let r = self.world.borrow().handles.entity(int(a.first()));
                let p = r.and_then(|r| self.game.try_borrow_mut().ok().and_then(|mut g| g.entity_pos(r)));
                one(vec3(p.unwrap_or([0.0; 3])))
            }
            "GetEntityHeading" => {
                let h = int(a.first());
                let (me_ped, r) = {
                    let w = self.world.borrow();
                    (w.local.map(|l| (l.ped, l.state.heading)), w.handles.entity(h))
                };
                let heading = match (me_ped, r) {
                    (Some((ped, hd)), Some(r)) if ped == r => Some(hd),
                    (_, Some(r)) => self.game.try_borrow_mut().ok().and_then(|mut g| g.entity_state(r)).map(|s| s.rot[2]),
                    _ => None,
                };
                one(Value::Float(heading.map_or(0.0, deg)))
            }
            "GetEntityModel" => {
                let h = int(a.first());
                let w = self.world.borrow();
                let r = w.handles.entity(h);
                let m = match r {
                    Some(r) if w.local.is_some_and(|l| l.ped == r) => w.local.map(|l| l.state.model),
                    Some(r) => w.entities.values().find(|e| e.game == Some(r)).map(|e| e.model).or_else(|| {
                        w.players.values().find(|p| p.ped == Some(r)).and_then(|p| p.state).map(|s| s.model)
                    }),
                    None => None,
                };
                one(Value::Int(m.unwrap_or(0) as i64))
            }
            "SetEntityCoords" | "SetEntityCoordsNoOffset" => {
                let h = int(a.first());
                let pos = [num(a.get(1)) as f32, num(a.get(2)) as f32, num(a.get(3)) as f32];
                let mut w = self.world.borrow_mut();
                let r = w.handles.entity(h);
                if r.is_some() && w.local.is_some_and(|l| Some(l.ped) == r) {
                    w.requests.push(ScriptRequest::Teleport { pos, heading: f32::NAN });
                } else if let Some(r) = r {
                    drop(w);
                    if let Ok(mut g) = self.game.try_borrow_mut() {
                        let mut st = g.entity_state(r).unwrap_or_default();
                        st.pos = pos;
                        g.drive_entity(r, &st, true);
                    }
                }
                Ok(vec![])
            }
            "GetVehiclePedIsIn" => {
                let h = int(a.first());
                let mut w = self.world.borrow_mut();
                let r = w.handles.entity(h);
                let v = match r {
                    Some(r) if w.local.is_some_and(|l| l.ped == r) => w.local.and_then(|l| l.vehicle).map(|v| v.entity),
                    Some(r) => {
                        let veh = w.players.values().find(|p| p.ped == Some(r)).and_then(|p| p.state).map(|s| s.vehicle).unwrap_or(0);
                        w.entities.get(&veh).and_then(|e| e.game)
                    }
                    None => None,
                };
                one(Value::Int(v.map_or(0, |v| w.handles.handle(v))))
            }
            "ExecuteCommand" => {
                self.commands.borrow_mut().push(text(a.first()));
                Ok(vec![])
            }
            "VimpAddChatLine" => {
                let author = text(a.first());
                let msg = text(a.get(1));
                let rgb = if a.len() >= 5 {
                    ((int(a.get(2)).clamp(0, 255) as u32) << 16) | ((int(a.get(3)).clamp(0, 255) as u32) << 8) | int(a.get(4)).clamp(0, 255) as u32
                } else {
                    0xFFFFFF
                };
                self.world.borrow_mut().chat.push((author, msg, rgb));
                Ok(vec![])
            }
            "VimpDisconnect" => {
                self.world.borrow_mut().requests.push(ScriptRequest::Disconnect);
                Ok(vec![])
            }
            _ => Err(format!("{name}: not a client function")),
        }
    }
}

/// The client's resources.
pub struct ClientResources {
    pub rt: Runtime,
    pub host: Rc<ClientHost>,
}

/// A key name for NUI-lite pages' `OnKey`.
pub fn key_name(vk: u32, shift: bool) -> Option<String> {
    Some(match vk {
        0x26 => "up".into(),
        0x28 => "down".into(),
        0x25 => "left".into(),
        0x27 => "right".into(),
        0x0D => "enter".into(),
        0x08 => "back".into(),
        0x1B => "escape".into(),
        0x09 => "tab".into(),
        0x20 => "space".into(),
        _ => crate::ui::key_char(vk, shift)?.to_string(),
    })
}

impl ClientResources {
    pub fn new(world: CShared, game: SharedGame, natives: Option<Rc<NativeTable>>) -> Self {
        let host = Rc::new(ClientHost::new(world, game, natives));
        let rt = Runtime::new(host.clone());
        Self { rt, host }
    }

    fn load(&self, r: LoadedResource) {
        let name = r.name.clone();
        if self.rt.state(&name) == Some(ResState::Started) {
            let _ = self.rt.stop(&name);
        }
        if let Err(e) = self.rt.add(&name, Rc::new(MemFiles::new(r.files))) {
            self.host.print("vimp", &e);
            return;
        }
        if let Err(e) = self.rt.start(&name) {
            self.host.print("vimp", &e);
        }
    }

    fn run_commands(&self) {
        let cmds = std::mem::take(&mut *self.host.commands.borrow_mut());
        for c in cmds {
            let me = i64::from(self.host.world.borrow().me);
            if !self.rt.command(me, &c) {
                self.host.world.borrow_mut().out.push(ClientMsg::Command { line: c });
            }
        }
    }
}

impl ClientScripts for ClientResources {
    fn start(&mut self, _w: &CShared, resources: Vec<LoadedResource>) {
        for r in resources {
            self.load(r);
        }
    }
    fn resource_started(&mut self, _w: &CShared, r: LoadedResource) {
        self.load(r);
    }
    fn resource_stopped(&mut self, _w: &CShared, name: &str) {
        let _ = self.rt.stop(name);
        let n = name.to_string();
        self.rt.remove_stopped(&|x| x != n);
    }
    fn net_event(&mut self, _w: &CShared, name: &str, payload: &[u8], source: u16) {
        self.rt.net_event(name, payload, i64::from(source));
        self.run_commands();
    }
    fn local_event(&mut self, _w: &CShared, name: &str, args: Vec<Value>) {
        self.rt.dispatch_local(name, Value::Nil, &args);
    }
    fn tick(&mut self, w: &CShared, _now_ms: u64) {
        let changes = std::mem::take(&mut w.borrow_mut().bag_changes);
        for c in changes {
            if c.key.starts_with(CONVAR_KEY) {
                continue;
            }
            self.rt.bag_changed(c.bag, &c.key, &c.value, c.replicated);
        }
        self.rt.tick();
        self.rt.pump_pages();
        self.run_commands();
    }
    fn command(&mut self, w: &CShared, line: &str) -> bool {
        let me = i64::from(w.borrow().me);
        let r = self.rt.command(me, line);
        self.run_commands();
        r
    }
    fn stop_all(&mut self, _w: &CShared) {
        self.rt.stop_all();
        self.rt.remove_stopped(&|_| false);
    }
    fn key(&mut self, _w: &CShared, vk: u32, down: bool, shift: bool) -> bool {
        if !down {
            return self.rt.page_focus().is_some();
        }
        match key_name(vk, shift) {
            Some(k) => self.rt.page_key(&k),
            None => self.rt.page_focus().is_some(),
        }
    }
    fn page(&mut self) -> Option<String> {
        self.rt.page()
    }
    fn wants_focus(&self) -> bool {
        self.rt.page_focus().is_some()
    }
}
