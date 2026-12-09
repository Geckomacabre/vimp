//! What the server knows, shared (through `Rc<RefCell<World>>`) between the server core and
//! the script runtime's host functions. Nothing here is borrowed across a script call.

use std::collections::{BTreeMap, HashMap};

use vimp_proto::{BagId, EntityKind, EntityState, PlayerState, SERVER_ID, ServerMsg, Value, VehicleDetail};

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
    /// Its wish to run the shared population (ClientMsg::Prefs; 1 by default).
    pub pop_priority: u8,
    /// The population role last sent: whose population it sees, and (a host) who follows it.
    pub pop_host: u16,
    pub pop_followers: Vec<u16>,
    /// It takes part in time and weather sync (ClientMsg::Prefs; on by default).
    pub world_sync: bool,
    /// Its look (model, appearance items) as last sent, when it was last passed on, and whether
    /// a newer one waits (at most [`LOOK_RELAY_MS`] apart).
    pub look: Option<(u64, Vec<u64>)>,
    pub look_sent_ms: u64,
    pub look_pending: bool,
    /// The weapons it carries as last sent (`ClientMsg::Loadout`), passed on as looks are.
    pub loadout: Option<Vec<u32>>,
    pub loadout_sent_ms: u64,
    pub loadout_pending: bool,
    /// Damage reports it may still send (see [`RateBudget`]), and armed-ped reports.
    pub hits: RateBudget,
    pub combat: RateBudget,
    pub coop: RateBudget,
    /// The last player whose damage report hurt it, and when (ms): its killer if it dies soon.
    pub last_hit: Option<(u16, u64)>,
    /// Its last state said it was dead.
    pub dead: bool,
}

/// Reports of one kind a player may send: `per_s` a second, up to that many at once.
///
/// Damage ([`HIT_PER_S`]): clients sum their hits on one target over 200 ms, so a fair player
/// sends 5 a second a target; this keeps a broken or cheating one from flooding everyone's games.
/// Deaths do not go this way (they are in each player's own state), so a burst of hits never holds
/// one back (ReVIved-MP's B123 kept the two on separate budgets for the same reason). Armed peds
/// ([`COMBAT_PER_S`]): a population host reports each on change and every 3 s. Co-op messages
/// ([`COOP_PER_S`]: wanted levels, quick chat, summons, mission status, skip votes): each goes on
/// a change, so a fair game sends a few a second at most (ReVIved-MP rate-limits wanted too).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateBudget {
    tokens: f32,
    at_ms: u64,
    per_s: f32,
}

pub const HIT_PER_S: f32 = 48.0;
pub const COMBAT_PER_S: f32 = 40.0;
pub const COOP_PER_S: f32 = 10.0;

impl RateBudget {
    pub fn new(per_s: f32) -> Self {
        Self { tokens: per_s, at_ms: 0, per_s }
    }

    pub fn hits() -> Self {
        Self::new(HIT_PER_S)
    }

    pub fn combat() -> Self {
        Self::new(COMBAT_PER_S)
    }

    pub fn coop() -> Self {
        Self::new(COOP_PER_S)
    }

    /// One report at `now_ms`: true when there is room for it.
    pub fn take(&mut self, now_ms: u64) -> bool {
        let dt = now_ms.saturating_sub(self.at_ms) as f32 / 1000.0;
        self.at_ms = self.at_ms.max(now_ms);
        self.tokens = (self.tokens + dt * self.per_s).min(self.per_s);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// A player's looks are passed on at most this often (ms); the last one always goes.
pub const LOOK_RELAY_MS: u64 = 250;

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
    /// An ambient ped or vehicle its owner's game made (population sync): stays with its owner
    /// (unless someone drives it) and goes when the owner does.
    pub population: bool,
    /// A vehicle's detail as its owners last sent it (merged), for players who see it later.
    pub detail: Option<VehicleDetail>,
    /// A shared NPC's outfit asset as its owner last sent it (`ClientMsg::EntityOutfit`).
    pub outfit: Option<[u32; 3]>,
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
    /// Time and weather sync.
    pub sync: crate::worldsync::WorldSync,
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
        self.entities.insert(net_id, Entity { net_id, kind, model, owner, creator, state, heading, population: false, detail: None, outfit: None });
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
        let mut adopted = Vec::new();
        for e in self.entities.values() {
            if let Some(&d) = drivers.get(&e.net_id) {
                if d != e.owner {
                    changes.push((e.net_id, d));
                }
                if e.population {
                    // Someone drives it: a networked vehicle like any other from now on.
                    adopted.push(e.net_id);
                }
                continue;
            }
            let owner_ok = self.is_active(e.owner);
            if e.population {
                // Population stays with the game that made it, and goes with it.
                if !owner_ok {
                    doomed.push(e.net_id);
                }
                continue;
            }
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
        for net_id in adopted {
            if let Some(e) = self.entities.get_mut(&net_id) {
                e.population = false;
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

    /// Population hosts: players within `range` of each other see one game's ambient peds and
    /// traffic. Only players who share population take part (priority 1 or more; 0 is a player
    /// with it off, who keeps its own and is sent no role). Players are taken by priority (then
    /// id); each joins the nearest host in range (its current one up to 1.25 x range, so roles do
    /// not flap at the edge) or becomes a host. A host nobody follows runs its own population,
    /// unshared. Changed roles are sent (ServerMsg::Population).
    pub fn population_roles(&mut self, range: f32) {
        let mut players: Vec<(u16, [f32; 3], u8, u16)> =
            self.active().filter(|p| p.pop_priority > 0).filter_map(|p| p.state.map(|s| (p.id, s.pos, p.pop_priority, p.pop_host))).collect();
        players.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        let d = |a: [f32; 3], b: [f32; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
        let mut hosts: Vec<(u16, [f32; 3])> = Vec::new();
        let mut assign: BTreeMap<u16, u16> = BTreeMap::new();
        for &(id, pos, _, cur) in &players {
            let near = hosts
                .iter()
                .map(|(h, hp)| (*h, d(*hp, pos)))
                .filter(|(h, dd)| *dd <= if *h == cur { range * 1.25 } else { range })
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            match near {
                Some((h, _)) => {
                    assign.insert(id, h);
                }
                None => {
                    hosts.push((id, pos));
                    assign.insert(id, id);
                }
            }
        }
        let mut followers: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
        for (&id, &h) in &assign {
            if id != h {
                followers.entry(h).or_default().push(id);
            }
        }
        let mut sends = Vec::new();
        // Those left out (sharing off, no position yet): their own population, unshared.
        let out: Vec<u16> = self.players.values().filter(|p| !assign.contains_key(&p.id) && (p.pop_host != SERVER_ID || !p.pop_followers.is_empty())).map(|p| p.id).collect();
        for id in out {
            if let Some(p) = self.players.get_mut(&id) {
                p.pop_host = SERVER_ID;
                p.pop_followers.clear();
                sends.push((id, ServerMsg::Population { host: SERVER_ID, followers: Vec::new() }));
            }
        }
        for (&id, &h) in &assign {
            let f = if h == id { followers.get(&id).cloned().unwrap_or_default() } else { Vec::new() };
            let host = if h == id && f.is_empty() { SERVER_ID } else { h };
            if let Some(p) = self.players.get_mut(&id)
                && (p.pop_host != host || p.pop_followers != f)
            {
                p.pop_host = host;
                p.pop_followers = f.clone();
                sends.push((id, ServerMsg::Population { host, followers: f }));
            }
        }
        for (id, m) in sends {
            self.send(Target::One(id), m);
        }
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
                pop_priority: 1,
                pop_host: SERVER_ID,
                pop_followers: Vec::new(),
                world_sync: true,
                look: None,
                look_sent_ms: 0,
                look_pending: false,
                loadout: None,
                loadout_sent_ms: 0,
                loadout_pending: false,
                hits: RateBudget::hits(),
                combat: RateBudget::combat(),
                coop: RateBudget::coop(),
                last_hit: None,
                dead: false,
            },
        );
    }

    #[test]
    fn coop_messages_have_a_budget_of_their_own() {
        let mut w = World::new("t", 8);
        player(&mut w, 1, [0.0; 3]);
        let p = w.players.get_mut(&1).unwrap();
        let sent = (0..50).filter(|_| p.coop.take(1000)).count();
        assert_eq!(sent, COOP_PER_S as usize, "a flood of quick chat or wanted levels: ten go");
        // The other budgets are untouched by it.
        assert!(p.hits.take(1000) && p.combat.take(1000));
        assert!(p.coop.take(1100), "a tenth of a second later: one more");
    }

    #[test]
    fn hit_budget_refills_and_caps() {
        let mut b = RateBudget::hits();
        let sent = (0..100).filter(|_| b.take(1000)).count();
        assert_eq!(sent, HIT_PER_S as usize, "a burst: the budget and no more");
        assert!(!b.take(1000));
        // Half a second later: half a budget.
        let sent = (0..100).filter(|_| b.take(1500)).count();
        assert_eq!(sent, (HIT_PER_S / 2.0) as usize);
        // A long silence refills no further than the cap; a clock going back takes nothing.
        let sent = (0..100).filter(|_| b.take(60_000)).count();
        assert_eq!(sent, HIT_PER_S as usize);
        assert!(!b.take(59_000));
    }

    fn roles(w: &World) -> Vec<(u16, u16, Vec<u16>)> {
        w.players.values().map(|p| (p.id, p.pop_host, p.pop_followers.clone())).collect()
    }

    #[test]
    fn population_hosts_by_priority_range_and_hysteresis() {
        let mut w = World::new("t", 8);
        player(&mut w, 1, [0.0, 0.0, 0.0]);
        player(&mut w, 2, [100.0, 0.0, 0.0]);
        player(&mut w, 3, [5000.0, 0.0, 0.0]);
        w.population_roles(200.0);
        assert_eq!(roles(&w), vec![(1, 1, vec![2]), (2, 1, vec![]), (3, SERVER_ID, vec![])], "1 hosts 2; 3 alone runs its own");
        let sent = w.out.len();
        w.population_roles(200.0);
        assert_eq!(w.out.len(), sent, "nothing changed, nothing sent");
        // 2 drifts to 230 m: still 1's (hysteresis); at 260 m on its own.
        w.players.get_mut(&2).unwrap().state.as_mut().unwrap().pos = [230.0, 0.0, 0.0];
        w.population_roles(200.0);
        assert_eq!(w.players[&2].pop_host, 1);
        w.players.get_mut(&2).unwrap().state.as_mut().unwrap().pos = [260.0, 0.0, 0.0];
        w.population_roles(200.0);
        assert_eq!(roles(&w)[..2], [(1, SERVER_ID, vec![]), (2, SERVER_ID, vec![])]);
        // 2's PC is faster (a higher priority): 2 hosts when they meet again.
        w.players.get_mut(&2).unwrap().pop_priority = 2;
        w.players.get_mut(&2).unwrap().state.as_mut().unwrap().pos = [50.0, 0.0, 0.0];
        w.population_roles(200.0);
        assert_eq!(roles(&w)[..2], [(1, 2, vec![]), (2, 2, vec![1])]);
        // 1 turns sharing off (priority 0): left out, both on their own.
        w.players.get_mut(&1).unwrap().pop_priority = 0;
        w.population_roles(200.0);
        assert_eq!(roles(&w)[..2], [(1, SERVER_ID, vec![]), (2, SERVER_ID, vec![])]);
    }

    #[test]
    fn population_entities_stay_with_their_game() {
        let mut w = World::new("t", 8);
        player(&mut w, 1, [0.0; 3]);
        player(&mut w, 2, [1000.0, 0.0, 0.0]);
        let ped = w.create_entity(EntityKind::Ped, 5, [999.0, 0.0, 0.0], 0.0, Some(1), 1);
        let car = w.create_entity(EntityKind::Vehicle, 6, [999.0, 0.0, 0.0], 0.0, Some(1), 1);
        w.entities.get_mut(&ped).unwrap().population = true;
        w.entities.get_mut(&car).unwrap().population = true;
        assert!(w.migrate_ownership(400.0).is_empty(), "far from 1, near 2: still 1's");
        // 2 drives the car: 2's, and no longer population.
        let s = w.players.get_mut(&2).unwrap().state.as_mut().unwrap();
        s.vehicle = car;
        s.seat = -1;
        assert_eq!(w.migrate_ownership(400.0), vec![(car, 2)]);
        assert!(!w.entities[&car].population);
        // 1 leaves: its population goes, the car 2 drives stays.
        w.players.remove(&1);
        w.migrate_ownership(400.0);
        assert!(!w.entities.contains_key(&ped));
        assert!(w.entities.contains_key(&car));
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
