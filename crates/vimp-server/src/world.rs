//! What the server knows, shared (through `Rc<RefCell<World>>`) between the server core and
//! the script runtime's host functions. Nothing here is borrowed across a script call.

use std::collections::{BTreeMap, HashMap};

use vimp_proto::{BagId, EntityKind, EntityState, PlayerState, SERVER_ID, ServerMsg, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Hello taken, scripts deciding (deferrals).
    Connecting,
    /// Welcome sent; downloading resources.
    Downloading,
    Active,
}

#[derive(Debug, Clone)]
pub struct Player {
    pub id: u16,
    pub conn: u32,
    pub name: String,
    pub endpoint: String,
    pub phase: Phase,
    pub state: Option<PlayerState>,
    pub joined_ms: u64,
    pub last_state_ms: u64,
    pub entities_made: u32,
}

#[derive(Debug, Clone)]
pub struct Entity {
    pub net_id: u32,
    pub kind: EntityKind,
    pub model: u64,
    /// SERVER_ID: nobody simulates it yet.
    pub owner: u16,
    /// The player that made it (None: a server script).
    pub creator: Option<u16>,
    pub state: EntityState,
    pub heading: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    All,
    AllExcept(u16),
    One(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Reliable,
    Unreliable,
}

#[derive(Debug, Clone)]
pub struct Outgoing {
    pub to: Target,
    pub lane: Lane,
    pub msg: ServerMsg,
}

#[derive(Debug, Clone, Default)]
pub struct Convar {
    pub value: String,
    /// `sets`: shown in server info.
    pub info: bool,
    /// `setr`: replicated to clients (GetConvar on the client).
    pub replicated: bool,
}

/// One key of a state bag.
#[derive(Debug, Clone, PartialEq)]
pub struct BagEntry {
    pub value: Value,
    pub replicated: bool,
}

/// A bag change for the scripts' change handlers (AddStateBagChangeHandler).
#[derive(Debug, Clone)]
pub struct BagChange {
    pub bag: BagId,
    pub key: String,
    pub value: Value,
    pub replicated: bool,
    /// Who set it (SERVER_ID: the server).
    pub from: u16,
}

#[derive(Debug, Default)]
pub struct World {
    pub hostname: String,
    pub max_clients: u16,
    pub now_ms: u64,
    pub players: BTreeMap<u16, Player>,
    pub entities: BTreeMap<u32, Entity>,
    pub next_net_id: u32,
    pub bags: HashMap<BagId, BTreeMap<String, BagEntry>>,
    pub bag_changes: Vec<BagChange>,
    pub convars: BTreeMap<String, Convar>,
    pub out: Vec<Outgoing>,
    /// Console commands queued by scripts (ExecuteCommand).
    pub commands: Vec<String>,
    /// Players scripts asked to drop: (id, reason).
    pub drops: Vec<(u16, String)>,
    /// Console output (the binary prints it; the listen server logs it).
    pub log: Vec<String>,
}

impl World {
    pub fn new(hostname: &str, max_clients: u16) -> Self {
        Self { hostname: hostname.into(), max_clients, next_net_id: 1, ..Default::default() }
    }

    pub fn print(&mut self, line: impl Into<String>) {
        let line = line.into();
        if self.log.len() < 10_000 {
            self.log.push(line);
        }
    }

    pub fn send(&mut self, to: Target, msg: ServerMsg) {
        self.out.push(Outgoing { to, lane: Lane::Reliable, msg });
    }

    pub fn active(&self) -> impl Iterator<Item = &Player> {
        self.players.values().filter(|p| p.phase == Phase::Active)
    }

    pub fn is_active(&self, id: u16) -> bool {
        self.players.get(&id).is_some_and(|p| p.phase == Phase::Active)
    }

    pub fn convar(&self, name: &str) -> Option<&str> {
        self.convars.get(name).map(|c| c.value.as_str())
    }

    pub fn set_convar(&mut self, name: &str, value: &str, info: bool, replicated: bool) {
        let c = self.convars.entry(name.to_string()).or_default();
        c.value = value.to_string();
        c.info |= info;
        c.replicated |= replicated;
    }

    pub fn bag_get(&self, bag: BagId, key: &str) -> Option<&BagEntry> {
        self.bags.get(&bag)?.get(key)
    }

    /// Sets a bag key; replicated keys go to every active client but `except`.
    /// Nil removes the key (as FiveM's `state:set(k, nil)`).
    pub fn bag_set(&mut self, bag: BagId, key: &str, value: Value, replicated: bool, from: u16) {
        let entries = self.bags.entry(bag).or_default();
        let previous = entries.get(key).cloned();
        if value.is_nil() {
            entries.remove(key);
        } else {
            entries.insert(key.to_string(), BagEntry { value: value.clone(), replicated });
        }
        let was_replicated = previous.as_ref().is_some_and(|p| p.replicated);
        if replicated || was_replicated {
            let msg = ServerMsg::StateBag { bag, key: key.to_string(), value: value.to_msgpack() };
            let to = if from == SERVER_ID { Target::All } else { Target::AllExcept(from) };
            self.send(to, msg);
        }
        self.bag_changes.push(BagChange { bag, key: key.to_string(), value, replicated, from });
    }

    /// May `player` set this bag? Its own player bag, or an entity it owns.
    pub fn may_set_bag(&self, player: u16, bag: BagId) -> bool {
        match bag {
            BagId::Global => false,
            BagId::Player(id) => id == player,
            BagId::Entity(net) => self.entities.get(&net).is_some_and(|e| e.owner == player),
        }
    }

    /// A networked entity made by a server script (owner picked by the ownership pass).
    pub fn create_entity(&mut self, kind: EntityKind, model: u64, pos: [f32; 3], heading: f32, creator: Option<u16>, owner: u16) -> u32 {
        let net_id = self.next_net_id;
        self.next_net_id = self.next_net_id.wrapping_add(1).max(1);
        let state = EntityState { time_ms: 0, pos, rot: [0.0, 0.0, heading], vel: [0.0; 3], ..Default::default() };
        self.entities.insert(net_id, Entity { net_id, kind, model, owner, creator, state, heading });
        net_id
    }

    pub fn entity_created_msg(e: &Entity, local_id: u32) -> ServerMsg {
        ServerMsg::EntityCreated {
            net_id: e.net_id,
            owner: e.owner,
            kind: e.kind,
            model: e.model,
            pos: e.state.pos,
            heading: e.heading,
            local_id,
        }
    }

    pub fn delete_entity(&mut self, net_id: u32) -> bool {
        if self.entities.remove(&net_id).is_none() {
            return false;
        }
        self.bags.remove(&BagId::Entity(net_id));
        self.send(Target::All, ServerMsg::EntityDeleted { net_id });
        true
    }

    pub fn player_pos(&self, id: u16) -> Option<[f32; 3]> {
        self.players.get(&id)?.state.map(|s| s.pos)
    }

    /// The server's authority over who simulates each entity:
    /// - the driver of a vehicle owns it;
    /// - an entity nobody owns, or whose owner left, goes to the nearest active player within
    ///   `range` (a client-made one with nobody near is deleted);
    /// - an owner further than `range` hands it to a player at least 30% nearer.
    ///
    /// Returns the changes made (net id, new owner); messages are queued.
    pub fn migrate_ownership(&mut self, range: f32) -> Vec<(u32, u16)> {
        let mut changes = Vec::new();
        let mut doomed = Vec::new();
        let drivers: HashMap<u32, u16> = self
            .active()
            .filter_map(|p| p.state.filter(|s| s.vehicle != 0 && s.seat == -1).map(|s| (s.vehicle, p.id)))
            .collect();
        let positions: Vec<(u16, [f32; 3])> = self.active().filter_map(|p| p.state.map(|s| (p.id, s.pos))).collect();
        let dist = |a: [f32; 3], b: [f32; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
        for e in self.entities.values() {
            if let Some(&d) = drivers.get(&e.net_id) {
                if d != e.owner {
                    changes.push((e.net_id, d));
                }
                continue;
            }
            let owner_ok = self.is_active(e.owner);
            let nearest = positions
                .iter()
                .map(|(id, p)| (*id, dist(*p, e.state.pos)))
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            if !owner_ok {
                match nearest {
                    Some((id, d)) if d <= range => changes.push((e.net_id, id)),
                    _ if e.creator.is_some() && e.owner != SERVER_ID => doomed.push(e.net_id),
                    _ if e.owner != SERVER_ID => changes.push((e.net_id, SERVER_ID)),
                    _ => {}
                }
                continue;
            }
            let own_d = self.player_pos(e.owner).map_or(f32::MAX, |p| dist(p, e.state.pos));
            if own_d > range
                && let Some((id, d)) = nearest
                && id != e.owner
                && d < own_d * 0.7
            {
                changes.push((e.net_id, id));
            }
        }
        for net_id in doomed {
            self.delete_entity(net_id);
        }
        for &(net_id, owner) in &changes {
            if let Some(e) = self.entities.get_mut(&net_id) {
                e.owner = owner;
            }
            self.send(Target::All, ServerMsg::EntityOwner { net_id, owner });
        }
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(w: &mut World, id: u16, pos: [f32; 3]) {
        w.players.insert(
            id,
            Player {
                id,
                conn: u32::from(id),
                name: format!("p{id}"),
                endpoint: String::new(),
                phase: Phase::Active,
                state: Some(PlayerState { pos, ..Default::default() }),
                joined_ms: 0,
                last_state_ms: 0,
                entities_made: 0,
            },
        );
    }

    #[test]
    fn ownership_follows_drivers_and_distance() {
        let mut w = World::new("t", 8);
        player(&mut w, 1, [0.0, 0.0, 0.0]);
        player(&mut w, 2, [1000.0, 0.0, 0.0]);
        let car = w.create_entity(EntityKind::Vehicle, 1, [990.0, 0.0, 0.0], 0.0, None, SERVER_ID);
        let far = w.create_entity(EntityKind::Object, 2, [5000.0, 0.0, 0.0], 0.0, None, SERVER_ID);
        assert_eq!(w.migrate_ownership(400.0), vec![(car, 2)], "nearest player in range; nobody near the other");
        assert_eq!(w.entities[&far].owner, SERVER_ID);
        // Player 1 drives it: the driver owns it.
        w.players.get_mut(&1).unwrap().state.as_mut().unwrap().vehicle = car;
        w.players.get_mut(&1).unwrap().state.as_mut().unwrap().seat = -1;
        assert_eq!(w.migrate_ownership(400.0), vec![(car, 1)]);
        // Player 1 leaves: a client-made entity with nobody near is deleted.
        let mine = w.create_entity(EntityKind::Vehicle, 3, [0.0, 0.0, 0.0], 0.0, Some(1), 1);
        w.players.remove(&1);
        let ch = w.migrate_ownership(400.0);
        assert!(!w.entities.contains_key(&mine), "{ch:?}");
        assert_eq!(w.entities[&car].owner, 2, "the car near player 2 goes to them");
    }

    #[test]
    fn bag_rules() {
        let mut w = World::new("t", 8);
        player(&mut w, 1, [0.0; 3]);
        let e = w.create_entity(EntityKind::Vehicle, 1, [0.0; 3], 0.0, Some(1), 1);
        assert!(w.may_set_bag(1, BagId::Player(1)));
        assert!(!w.may_set_bag(1, BagId::Player(2)));
        assert!(!w.may_set_bag(1, BagId::Global));
        assert!(w.may_set_bag(1, BagId::Entity(e)));
        assert!(!w.may_set_bag(2, BagId::Entity(e)));
        w.bag_set(BagId::Global, "weather", Value::str("rain"), true, SERVER_ID);
        w.bag_set(BagId::Global, "secret", Value::Int(1), false, SERVER_ID);
        assert_eq!(w.out.len(), 1, "only the replicated key is sent");
        w.bag_set(BagId::Global, "weather", Value::Nil, true, SERVER_ID);
        assert!(w.bag_get(BagId::Global, "weather").is_none());
        assert_eq!(w.bag_changes.len(), 3);
    }
}
