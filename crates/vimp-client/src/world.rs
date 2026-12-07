//! What the client knows, shared (`Rc<RefCell<ClientWorld>>`) between the client core and
//! the client script runtime. Never borrowed across a script call.

use std::collections::{BTreeMap, HashMap};

use vimp_proto::{BagId, ClientMsg, EntityKind, PlayerState, Value};

use crate::game::{GameRef, LocalPlayer};

#[derive(Debug, Clone, Default)]
pub struct PlayerInfo {
    pub name: String,
    /// Its ped in this game (remote players: our replica; us: our own ped).
    pub ped: Option<GameRef>,
    pub state: Option<PlayerState>,
}

#[derive(Debug, Clone, Copy)]
pub struct EntityInfo {
    pub kind: EntityKind,
    pub model: u64,
    pub owner: u16,
    pub game: Option<GameRef>,
}

#[derive(Debug, Clone)]
pub struct BagChange {
    pub bag: BagId,
    pub key: String,
    pub value: Value,
    pub replicated: bool,
    /// Set by this client (true) or received (false).
    pub local: bool,
}

/// Integer script handles for game entities, as FiveM's Lua sees them.
#[derive(Debug, Default, Clone)]
pub struct Handles {
    by_ref: HashMap<GameRef, i64>,
    by_handle: HashMap<i64, GameRef>,
    next: i64,
}

impl Handles {
    /// The handle for `r` (made on first use). 0 for the null reference.
    pub fn handle(&mut self, r: GameRef) -> i64 {
        if r == [0, 0] {
            return 0;
        }
        if let Some(&h) = self.by_ref.get(&r) {
            return h;
        }
        // FiveM handles are positive ints; start where they look like handles.
        self.next = if self.next == 0 { 256 } else { self.next + 1 };
        let h = self.next;
        self.by_ref.insert(r, h);
        self.by_handle.insert(h, r);
        h
    }
    /// A handle for an entity that does not exist yet (a script's spawn in flight); bound
    /// with [`Handles::bind`] when it does.
    pub fn reserve(&mut self) -> i64 {
        self.next = if self.next == 0 { 256 } else { self.next + 1 };
        self.next
    }
    pub fn bind(&mut self, h: i64, r: GameRef) {
        if let Some(old) = self.by_ref.insert(r, h) {
            self.by_handle.remove(&old);
        }
        self.by_handle.insert(h, r);
    }
    pub fn entity(&self, h: i64) -> Option<GameRef> {
        self.by_handle.get(&h).copied()
    }
    pub fn forget(&mut self, r: GameRef) {
        if let Some(h) = self.by_ref.remove(&r) {
            self.by_handle.remove(&h);
        }
    }
    pub fn len(&self) -> usize {
        self.by_ref.len()
    }
    pub fn is_empty(&self) -> bool {
        self.by_ref.is_empty()
    }
}

/// A request from client scripts the core carries out on its next tick.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptRequest {
    /// An entity a script made: spawned here and, if `networked`, registered with the server
    /// (we own it).
    Create { kind: EntityKind, model: u64, pos: [f32; 3], heading: f32, local_id: u32, networked: bool },
    /// Deletes a script's entity (and, if networked and ours, tells the server).
    Delete { entity: GameRef },
    Teleport { pos: [f32; 3], heading: f32 },
    Disconnect,
}

#[derive(Debug, Default)]
pub struct ClientWorld {
    pub me: u16,
    pub server_name: String,
    pub now_ms: u64,
    pub players: BTreeMap<u16, PlayerInfo>,
    pub entities: BTreeMap<u32, EntityInfo>,
    pub bags: HashMap<BagId, BTreeMap<String, Value>>,
    pub bag_changes: Vec<BagChange>,
    pub out: Vec<ClientMsg>,
    /// Chat lines to show: (author, text, rgb).
    pub chat: Vec<(String, String, u32)>,
    pub handles: Handles,
    pub local: Option<LocalPlayer>,
    pub requests: Vec<ScriptRequest>,
    pub next_local_id: u32,
    /// Handles scripts already hold for spawns in flight: local id -> handle.
    pub pending_handles: HashMap<u32, i64>,
    /// Replicated convars (setr) the server announced through the global bag.
    pub convars: BTreeMap<String, String>,
    pub log: Vec<String>,
}

impl ClientWorld {
    pub fn bag_get(&self, bag: BagId, key: &str) -> Option<&Value> {
        self.bags.get(&bag)?.get(key)
    }

    /// Sets a bag key from a client script: kept locally, sent if replicated (the server
    /// accepts only our own player bag and entities we own).
    pub fn bag_set(&mut self, bag: BagId, key: &str, value: Value, replicated: bool) {
        let e = self.bags.entry(bag).or_default();
        if value.is_nil() {
            e.remove(key);
        } else {
            e.insert(key.to_string(), value.clone());
        }
        if replicated {
            self.out.push(ClientMsg::StateBag { bag, key: key.to_string(), value: value.to_msgpack(), replicated });
        }
        self.bag_changes.push(BagChange { bag, key: key.to_string(), value, replicated, local: true });
    }

    /// A bag change from the server.
    pub fn bag_received(&mut self, bag: BagId, key: &str, value: Value) {
        let e = self.bags.entry(bag).or_default();
        if value.is_nil() {
            e.remove(key);
        } else {
            e.insert(key.to_string(), value.clone());
        }
        self.bag_changes.push(BagChange { bag, key: key.to_string(), value, replicated: true, local: false });
    }

    pub fn print(&mut self, line: impl Into<String>) {
        if self.log.len() < 10_000 {
            self.log.push(line.into());
        }
    }

    pub fn net_id_of(&self, r: GameRef) -> Option<u32> {
        self.entities.iter().find(|(_, e)| e.game == Some(r)).map(|(id, _)| *id)
    }
}
