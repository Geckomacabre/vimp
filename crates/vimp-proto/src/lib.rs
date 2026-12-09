//! vimp's wire protocol: the messages a vimp client and server exchange, the MessagePack
//! values net events and state bags carry, model keys and join codes.
//!
//! Pure data and pure functions; no I/O. Every decoder is total: hostile bytes give an
//! error, never a panic (see the fuzz test at the bottom).

pub mod codec;
pub mod coop;
pub mod joincode;
pub mod master;
pub mod session;
pub mod model;
pub mod msg;
pub mod recording;
pub mod status;
pub mod value;
pub mod vehicle;
pub mod weather;

pub use codec::DecodeError;
pub use coop::{CoopMsg, QUICK_CHAT};
pub use msg::{
    BagId, ClientMsg, EntityCombat, EntityKind, EntityState, FileInfo, MAX_LOADOUT, MAX_LOOK_ITEMS, PROTOCOL_TAG, PROTOCOL_VERSION, PlayerState, ResourceInfo, SERVER_ID, ServerMsg, Victim,
    WorldState, combat_flags, entity_flags, file_hash, flags, manifest_hash,
};
pub use value::Value;
pub use vehicle::{MAX_FITTED, MAX_LOOKS, MAX_MODS, MAX_PLATE, VehicleDetail, detail, vehicle_flags};

#[cfg(test)]
mod fuzz {
    use super::*;

    /// xorshift64*: deterministic, no dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
        fn f(&mut self) -> f32 {
            (self.below(2_000_000) as f32 - 1_000_000.0) / 100.0
        }
        fn s(&mut self) -> String {
            let n = self.below(40) as usize;
            (0..n).map(|_| char::from_u32(0x20 + self.below(0x2FF) as u32).unwrap_or('?')).collect()
        }
        fn v3(&mut self) -> [f32; 3] {
            [self.f(), self.f(), self.f()]
        }
        fn value(&mut self, depth: u32) -> Value {
            match self.below(if depth > 3 { 6 } else { 8 }) {
                0 => Value::Nil,
                1 => Value::Bool(self.below(2) == 1),
                2 => Value::Int(self.next() as i64 >> self.below(64)),
                3 => Value::Float(f64::from(self.f())),
                4 => Value::Str(self.s()),
                5 => Value::Bin((0..self.below(20)).map(|_| self.next() as u8).collect()),
                6 => Value::Array((0..self.below(20)).map(|_| self.value(depth + 1)).collect()),
                _ => Value::Map((0..self.below(20)).map(|_| (Value::Str(self.s()), self.value(depth + 1))).collect()),
            }
        }
        fn state(&mut self) -> PlayerState {
            PlayerState {
                time_ms: self.next() as u32,
                pos: self.v3(),
                heading: self.f(),
                vel: self.v3(),
                speed: self.f(),
                model: self.next(),
                vehicle: self.next() as u32,
                seat: self.next() as i8,
                health: self.next() as u16,
                flags: self.next() as u16,
                weapon: self.next() as u32,
                aim: self.v3(),
                item_state: self.next() as u32,
            }
        }
        fn es(&mut self) -> EntityState {
            EntityState {
                time_ms: self.next() as u32,
                pos: self.v3(),
                rot: self.v3(),
                vel: self.v3(),
                ang_vel: self.v3(),
                health: self.next() as u16,
                flags: self.next() as u8,
                vehicle: self.next() as u32,
                seat: self.next() as i8,
                vehicle_flags: self.next() as u16,
                vehicle_known: self.next() as u16,
                steer: self.next() as i8,
                throttle: self.next() as i8,
                brake: self.next() as u8,
                handbrake: self.next() & 1 != 0,
            }
        }
        fn detail(&mut self) -> VehicleDetail {
            VehicleDetail {
                has: self.next() as u16,
                colours: [self.next() as u16, self.next() as u16, self.next() as u16, self.next() as u16],
                mods: (0..self.below(MAX_MODS as u64 + 1)).map(|_| (self.next() as u8, self.next() as i16)).collect(),
                plate: self.s(),
                livery: self.next() as i16,
                lock: self.next() as u8,
                windows_broken: self.next() as u8,
                doors_open: self.next() as u8,
                doors_broken: self.next() as u8,
                tyres_burst: self.next() as u8,
                body_health: self.f(),
                engine_health: self.f(),
                petrol_health: self.f(),
                looks: (0..self.below(MAX_LOOKS as u64 + 1)).map(|_| (self.next() as u32, self.next() as u32)).collect(),
                fitted: (0..self.below(MAX_FITTED as u64 + 1)).map(|_| self.next() as u32).collect(),
            }
            .normalized()
        }
        fn details(&mut self) -> Vec<(u32, VehicleDetail)> {
            (0..self.below(6)).map(|_| (self.next() as u32, self.detail())).collect()
        }
        fn bag(&mut self) -> BagId {
            match self.below(3) {
                0 => BagId::Global,
                1 => BagId::Player(self.next() as u16),
                _ => BagId::Entity(self.next() as u32),
            }
        }
        fn kind(&mut self) -> EntityKind {
            [EntityKind::Ped, EntityKind::Vehicle, EntityKind::Object][self.below(3) as usize]
        }
        fn res(&mut self) -> ResourceInfo {
            ResourceInfo {
                name: self.s(),
                files: (0..self.below(5)).map(|_| FileInfo { path: self.s(), size: self.next() as u32, hash: [self.next() as u8; 16] }).collect(),
            }
        }
        fn victim(&mut self) -> Victim {
            if self.below(2) == 0 { Victim::Player(self.next() as u16) } else { Victim::Entity(self.next() as u32) }
        }
        fn world(&mut self) -> WorldState {
            WorldState {
                hours: self.below(24) as u8,
                minutes: self.below(60) as u8,
                seconds: self.below(60) as u8,
                paused: self.below(2) == 0,
                weather: self.next() as u32,
            }
        }
        fn combat(&mut self) -> EntityCombat {
            EntityCombat { entity: self.next() as u32, weapon: self.next() as u32, target: self.next() as u16, flags: self.next() as u8, shots: self.next() as u8 }
        }
        fn weapons(&mut self) -> Vec<u32> {
            (0..self.below(MAX_LOADOUT as u64 + 1)).map(|_| self.next() as u32).collect()
        }
        fn items(&mut self) -> Vec<u64> {
            (0..self.below(MAX_LOOK_ITEMS as u64 + 1)).map(|_| self.next()).collect()
        }
        fn client(&mut self) -> ClientMsg {
            match self.below(21) {
                0 => ClientMsg::Hello { proto: self.next() as u16, name: self.s(), build: self.s(), password: self.s() },
                1 => ClientMsg::ResourcesReady { manifest: [self.next() as u8; 16] },
                2 => ClientMsg::RequestFile { resource: self.s(), path: self.s() },
                3 => ClientMsg::State(self.state()),
                4 => ClientMsg::Event { name: self.s(), payload: self.value(0).to_msgpack() },
                5 => ClientMsg::StateBag { bag: self.bag(), key: self.s(), value: self.value(0).to_msgpack(), replicated: self.below(2) == 0 },
                6 => ClientMsg::EntityCreate { local_id: self.next() as u32, kind: self.kind(), model: self.next(), pos: self.v3(), heading: self.f(), population: self.below(2) == 0 },
                7 => ClientMsg::EntityDelete { net_id: self.next() as u32 },
                8 => ClientMsg::EntityStates((0..self.below(10)).map(|_| (self.next() as u32, self.es())).collect()),
                9 => ClientMsg::Command { line: self.s() },
                10 => ClientMsg::Chat { text: self.s() },
                11 => ClientMsg::Shot { from: self.v3(), to: self.v3(), weapon: self.next() as u32 },
                12 => ClientMsg::Damage { victim: self.victim(), amount: self.next() as u16, weapon: self.next() as u32 },
                13 => ClientMsg::Prefs { population_priority: self.next() as u8, world_sync: self.below(2) == 0 },
                14 => ClientMsg::World(self.world()),
                15 => ClientMsg::Look { model: self.next(), items: self.items() },
                16 => ClientMsg::VehicleDetails(self.details()),
                17 => ClientMsg::Loadout { weapons: self.weapons() },
                18 => ClientMsg::EntityCombat(self.combat()),
                19 => ClientMsg::EntityOutfit { entity: self.next() as u32, outfit: [self.next() as u32, self.next() as u32, self.next() as u32] },
                _ => ClientMsg::Bye,
            }
        }
        fn server(&mut self) -> ServerMsg {
            match self.below(26) {
                0 => ServerMsg::Welcome {
                    proto: self.next() as u16,
                    player_id: self.next() as u16,
                    server_name: self.s(),
                    max_clients: self.next() as u16,
                    resources: (0..self.below(4)).map(|_| self.res()).collect(),
                    manifest: [self.next() as u8; 16],
                },
                1 => ServerMsg::Reject { reason: self.s() },
                2 => ServerMsg::FileChunk {
                    resource: self.s(),
                    path: self.s(),
                    offset: self.next() as u32,
                    total: self.next() as u32,
                    data: (0..self.below(100)).map(|_| self.next() as u8).collect(),
                },
                3 => ServerMsg::Ready,
                4 => ServerMsg::PlayerJoined { id: self.next() as u16, name: self.s() },
                5 => ServerMsg::PlayerLeft { id: self.next() as u16, reason: self.s() },
                6 => ServerMsg::Snapshot { time_ms: self.next() as u32, players: (0..self.below(8)).map(|_| (self.next() as u16, self.state())).collect() },
                7 => ServerMsg::Event { name: self.s(), payload: self.value(0).to_msgpack(), source: self.next() as u16 },
                8 => ServerMsg::StateBag { bag: self.bag(), key: self.s(), value: self.value(0).to_msgpack() },
                9 => ServerMsg::EntityCreated {
                    net_id: self.next() as u32,
                    owner: self.next() as u16,
                    kind: self.kind(),
                    model: self.next(),
                    pos: self.v3(),
                    heading: self.f(),
                    local_id: self.next() as u32,
                },
                10 => ServerMsg::EntityDeleted { net_id: self.next() as u32 },
                11 => ServerMsg::EntityOwner { net_id: self.next() as u32, owner: self.next() as u16 },
                12 => ServerMsg::EntityStates((0..self.below(10)).map(|_| (self.next() as u32, self.es())).collect()),
                13 => ServerMsg::ChatLine { author: self.s(), text: self.s(), rgb: self.next() as u32 },
                14 => ServerMsg::ResourceStart(self.res()),
                15 => ServerMsg::ResourceStop { name: self.s() },
                16 => ServerMsg::Shot { player: self.next() as u16, from: self.v3(), to: self.v3(), weapon: self.next() as u32 },
                17 => ServerMsg::Damage { attacker: self.next() as u16, victim: self.victim(), amount: self.next() as u16, weapon: self.next() as u32 },
                18 => ServerMsg::Population { host: self.next() as u16, followers: (0..self.below(6)).map(|_| self.next() as u16).collect() },
                19 => ServerMsg::World {
                    source: self.next() as u16,
                    state: (self.below(2) == 0).then(|| self.world()),
                    transition: self.below(600) as f32,
                    forced: self.below(2) == 0,
                },
                20 => ServerMsg::Look { player: self.next() as u16, model: self.next(), items: self.items() },
                21 => ServerMsg::VehicleDetails(self.details()),
                22 => ServerMsg::Loadout { player: self.next() as u16, weapons: self.weapons() },
                23 => ServerMsg::EntityCombat(self.combat()),
                24 => ServerMsg::EntityOutfit { entity: self.next() as u32, outfit: [self.next() as u32, self.next() as u32, self.next() as u32] },
                _ => ServerMsg::Kick { reason: self.s() },
            }
        }
    }

    #[test]
    fn every_message_round_trips() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..20_000 {
            let c = rng.client();
            assert_eq!(ClientMsg::decode(&c.encode()).as_ref(), Ok(&c));
            let s = rng.server();
            assert_eq!(ServerMsg::decode(&s.encode()).as_ref(), Ok(&s));
            let v = rng.value(0);
            assert_eq!(Value::from_msgpack(&v.to_msgpack()).as_ref(), Ok(&v));
        }
    }

    /// Random bytes, truncations and bit flips of valid messages: decoding never panics.
    #[test]
    fn decoders_survive_garbage() {
        let mut rng = Rng(42);
        for i in 0..50_000 {
            let mut bytes = if i % 2 == 0 { rng.client().encode() } else { rng.server().encode() };
            match rng.below(3) {
                0 => bytes.truncate(rng.below(bytes.len() as u64 + 1) as usize),
                1 => {
                    for _ in 0..1 + rng.below(4) {
                        let at = rng.below(bytes.len() as u64) as usize;
                        if let Some(b) = bytes.get_mut(at) {
                            *b ^= 1 << rng.below(8);
                        }
                    }
                }
                _ => bytes = (0..rng.below(64)).map(|_| rng.next() as u8).collect(),
            }
            let _ = ClientMsg::decode(&bytes);
            let _ = ServerMsg::decode(&bytes);
            let _ = Value::from_msgpack(&bytes);
        }
    }

    #[test]
    fn non_finite_floats_are_zeroed() {
        let s = PlayerState { pos: [f32::NAN, 1.0, f32::INFINITY], ..Default::default() };
        let ClientMsg::State(back) = ClientMsg::decode(&ClientMsg::State(s).encode()).unwrap() else { panic!() };
        assert_eq!(back.pos, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn looks_are_capped() {
        let items: Vec<u64> = (0..MAX_LOOK_ITEMS as u64 + 10).collect();
        let m = ClientMsg::Look { model: 7, items: items.clone() };
        let ClientMsg::Look { items: back, .. } = ClientMsg::decode(&m.encode()).unwrap() else { panic!() };
        assert_eq!(back, items[..MAX_LOOK_ITEMS], "sent capped");
        // A hostile count (65) is refused, not read.
        let mut bytes = ServerMsg::Look { player: 1, model: 7, items: vec![1; MAX_LOOK_ITEMS] }.encode();
        assert_eq!(bytes[11], MAX_LOOK_ITEMS as u8);
        bytes[11] = MAX_LOOK_ITEMS as u8 + 1;
        bytes.extend_from_slice(&[0; 8]);
        assert!(ServerMsg::decode(&bytes).is_err());
        let empty = ServerMsg::Look { player: 1, model: 7, items: vec![] };
        assert_eq!(ServerMsg::decode(&empty.encode()).unwrap(), empty, "an empty look is a look");
    }

    #[test]
    fn loadouts_are_capped() {
        let weapons: Vec<u32> = (0..MAX_LOADOUT as u32 + 5).collect();
        let ClientMsg::Loadout { weapons: back } = ClientMsg::decode(&ClientMsg::Loadout { weapons: weapons.clone() }.encode()).unwrap() else { panic!() };
        assert_eq!(back, weapons[..MAX_LOADOUT], "sent capped");
        // A hostile count (129) is refused, not read.
        let mut bytes = ServerMsg::Loadout { player: 1, weapons: vec![1; MAX_LOADOUT] }.encode();
        assert_eq!(bytes[3..5], [0x80, 0x01], "128 as a varint");
        bytes[3] = 0x81;
        bytes.extend_from_slice(&[0; 4]);
        assert!(ServerMsg::decode(&bytes).is_err());
        let empty = ServerMsg::Loadout { player: 1, weapons: vec![] };
        assert_eq!(ServerMsg::decode(&empty.encode()).unwrap(), empty, "carrying nothing is a loadout");
    }

    #[test]
    fn world_clock_is_wrapped() {
        let mut w = WorldState { hours: 23, minutes: 59, seconds: 50, ..Default::default() };
        assert_eq!(w.day_seconds(), 86_390);
        w.set_day_seconds(86_390 + 20);
        assert_eq!((w.hours, w.minutes, w.seconds), (0, 0, 10));
        // A hostile clock (25:61:99) arrives wrapped.
        let bytes = ServerMsg::World { source: 1, state: Some(w), transition: 15.0, forced: false }.encode();
        let mut bad = bytes.clone();
        bad[4] = 25;
        bad[5] = 61;
        bad[6] = 99;
        let ServerMsg::World { state: Some(s), .. } = ServerMsg::decode(&bad).unwrap() else { panic!() };
        assert_eq!((s.hours, s.minutes, s.seconds), (1, 1, 39));
    }

    #[test]
    fn bag_names() {
        for b in [BagId::Global, BagId::Player(3), BagId::Entity(77)] {
            assert_eq!(BagId::parse(&b.name()), Some(b));
        }
        assert_eq!(BagId::parse("player:x"), None);
        assert_eq!(BagId::parse("thing:1"), None);
    }

    #[test]
    fn manifest_hash_depends_on_every_file() {
        let a = vec![ResourceInfo { name: "chat".into(), files: vec![FileInfo { path: "c.lua".into(), size: 3, hash: file_hash(b"abc") }] }];
        let mut b = a.clone();
        b[0].files[0].hash = file_hash(b"abd");
        assert_ne!(manifest_hash(&a), manifest_hash(&b));
        assert_eq!(manifest_hash(&a), manifest_hash(&a.clone()));
    }
}
