//! One server and simulated clients over real UDP on 127.0.0.1: the join handshake with a
//! resource download and hash check, player sync and interpolation onto stub peds, vehicle
//! registration, replicas and ownership, chat, state bags and disconnects.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use vimp_client::stub::StubGame;
use vimp_client::{Client, ClientConfig, NoClientScripts, Phase};
use vimp_proto::{BagId, EntityKind, FileInfo, ResourceInfo, Value, file_hash};
use vimp_server::{Scripts, Server, ServerConfig, Shared};

const PLAYER_MODEL: u64 = 0x6B13_B6B4_3F95_9856;
const CAR: u64 = 0x4A10_7770_FE63_D53A;

/// Serves one client resource; `lie` makes the listed hash wrong (a mismatch).
struct OneResource {
    data: Vec<u8>,
    lie: bool,
}

impl Scripts for OneResource {
    fn client_resources(&self) -> Vec<ResourceInfo> {
        let mut hash = file_hash(&self.data);
        if self.lie {
            hash[0] ^= 1;
        }
        vec![ResourceInfo { name: "demo".into(), files: vec![FileInfo { path: "client.lua".into(), size: self.data.len() as u32, hash }] }]
    }
    fn client_file(&self, resource: &str, path: &str) -> Option<Vec<u8>> {
        (resource == "demo" && path == "client.lua").then(|| self.data.clone())
    }
}

struct Rig {
    server: Server,
    clients: Vec<(Client, Rc<RefCell<StubGame>>)>,
}

impl Rig {
    fn new(scripts: Box<dyn Scripts>, cfg: ServerConfig) -> Self {
        let server = Server::new(ServerConfig { endpoint: "127.0.0.1:0".parse().unwrap(), ..cfg }, scripts).unwrap();
        Self { server, clients: Vec::new() }
    }

    fn add(&mut self, name: &str, pos: [f32; 3], password: &str) -> usize {
        self.add_with(ClientConfig { name: name.into(), password: password.into(), ..Default::default() }, pos)
    }

    /// A player with shared population on (it is off by default).
    fn add_sharing(&mut self, name: &str, pos: [f32; 3]) -> usize {
        let population = vimp_client::PopulationConfig { enabled: true, ..Default::default() };
        self.add_with(ClientConfig { name: name.into(), population, ..Default::default() }, pos)
    }

    fn add_with(&mut self, cfg: ClientConfig, pos: [f32; 3]) -> usize {
        let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, pos)));
        let mut c = Client::new(cfg, game.clone(), Box::new(NoClientScripts));
        c.connect(self.server.local_addr());
        self.clients.push((c, game));
        self.clients.len() - 1
    }

    fn step(&mut self) {
        self.server.tick(Instant::now());
        for (c, g) in &mut self.clients {
            c.tick();
            g.borrow_mut().step();
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    fn until(&mut self, what: &str, mut f: impl FnMut(&mut Self) -> bool) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            self.step();
            if f(self) {
                return;
            }
        }
        let log = self.server.take_log();
        panic!("timed out waiting for: {what}\nserver log: {log:#?}\nclient phases: {:?}", self.clients.iter().map(|c| c.0.phase.clone()).collect::<Vec<_>>());
    }

    fn run_for(&mut self, ms: u64) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(ms) {
            self.step();
        }
    }

    fn c(&self, i: usize) -> &Client {
        &self.clients[i].0
    }
    fn g(&self, i: usize) -> std::cell::RefMut<'_, StubGame> {
        self.clients[i].1.borrow_mut()
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[test]
fn two_players_meet_drive_and_leave() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".repeat(5000), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined (with a 55 KB resource download)", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let (ida, idb) = (rig.c(a).me(), rig.c(b).me());
    assert_ne!(ida, idb);
    rig.until("each sees the other", |r| r.c(a).world.borrow().players.contains_key(&idb) && r.c(b).world.borrow().players.contains_key(&ida));
    assert_eq!(rig.c(b).world.borrow().players[&ida].name, "Ann");

    // Bob's game gets a ped for Ann, with her model, where she stands.
    rig.until("Ann's ped at Bob's", |r| !r.c(b).remote_peds().is_empty());
    let (_, ped) = rig.c(b).remote_peds()[0];
    {
        let g = rig.g(b);
        let e = &g.entities[&ped];
        assert_eq!(e.model, PLAYER_MODEL);
        assert!(dist(e.pos, [100.0, 200.0, 30.0]) < 0.5, "{:?}", e.pos);
    }

    // Ann walks; Bob's copy follows, smoothly (driven, not only teleported).
    for i in 0..60 {
        let x = 100.0 + i as f32 * 0.25;
        rig.g(a).walk([x, 200.0, 30.0], 1.0, [5.0, 0.0, 0.0]);
        rig.run_for(10);
    }
    rig.until("Ann's copy caught up", |r| dist(r.g(b).entities[&ped].pos, [114.75, 200.0, 30.0]) < 0.6);
    {
        let g = rig.g(b);
        let e = &g.entities[&ped];
        // remote_motion = tasks (the default): walk tasks at the sender's gait (5 m/s: run, a
        // sprint while it catches up), a few a second rather than a placement every frame.
        assert!(e.tasks >= 2, "walk tasks: {e:?}");
        assert!(matches!(e.task.map(|t| t.1), Some(b) if b == vimp_client::motion::RUN || b == vimp_client::motion::SPRINT), "{e:?}");
        assert!((e.heading - 1.0).abs() < 0.01);
    }

    // Ann gets in a car and drives it: it becomes networked, owned by her; Bob gets a copy
    // with Ann's ped in the driver's seat.
    let car = {
        let mut g = rig.g(a);
        let car = g.make(EntityKind::Vehicle, CAR, [115.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        car
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let (net, owner, _) = rig.c(a).entity_refs()[0];
    assert_eq!(owner, ida);
    rig.until("Bob has a copy with Ann in it", |r| {
        let refs = r.c(b).entity_refs();
        let Some((_, _, Some(copy))) = refs.iter().find(|(id, _, _)| *id == net).copied() else { return false };
        r.g(b).entities[&ped].vehicle == Some((copy, -1))
    });
    for i in 0..40 {
        rig.g(a).walk([115.0 + i as f32, 200.0, 30.0], 0.5, [20.0, 0.0, 0.0]);
        rig.run_for(10);
    }
    let copy = rig.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2).unwrap();
    rig.until("the copy follows", |r| dist(r.g(b).entities[&copy].pos, [154.0, 200.0, 30.0]) < 1.0);
    assert!(rig.g(b).entities[&copy].steers > 0, "steered by velocity (vehicle_smoothing = 1)");
    assert_eq!(rig.g(b).of_kind(EntityKind::Vehicle).len(), 1, "one copy, not one a tick");

    // Chat goes to everyone.
    rig.clients[b].0.chat("hello there");
    rig.until("Ann sees Bob's line", |r| r.g(a).hud.as_deref().is_some_and(|h| h.contains("hello there") && h.contains("Bob:")));

    // State bags: Bob's own bag replicates; someone else's is refused by the server.
    rig.c(b).world.borrow_mut().bag_set(BagId::Player(idb), "job", Value::str("taxi"), true);
    rig.c(b).world.borrow_mut().bag_set(BagId::Player(ida), "job", Value::str("hacked"), true);
    rig.until("Ann sees Bob's job", |r| r.c(a).world.borrow().bag_get(BagId::Player(idb), "job") == Some(&Value::str("taxi")));
    rig.run_for(100);
    assert_eq!(rig.c(a).world.borrow().bag_get(BagId::Player(ida), "job"), None);
    {
        let w = rig.server.world.borrow();
        assert!(w.bag_get(BagId::Player(ida), "job").is_none());
    }

    // A server-made entity goes to the nearest player and appears in both games.
    let crate_net = rig.server.create_entity(EntityKind::Object, 0x1234, [150.0, 200.0, 30.0], 0.0);
    rig.until("the object's owner is set and both have it", |r| {
        let ok = |i: usize| r.c(i).entity_refs().iter().any(|(id, o, g)| *id == crate_net && *o != vimp_proto::SERVER_ID && g.is_some());
        ok(a) && ok(b)
    });

    // Ann leaves: her ped goes from Bob's game; her car (Bob is near) becomes Bob's.
    rig.clients[a].0.disconnect("bye");
    rig.until("Bob saw Ann leave", |r| r.c(b).remote_peds().is_empty() && !r.c(b).world.borrow().players.contains_key(&ida));
    assert!(!rig.g(b).entities.contains_key(&ped), "the ped was deleted");
    rig.until("the car is Bob's now", |r| r.c(b).entity_refs().iter().any(|(id, o, _)| *id == net && *o == idb));
    assert!(rig.g(a).of_kind(EntityKind::Object).is_empty(), "Ann's copies were removed when she left");
}

/// Ann gets into a parked car Bob's game has too (its model, where she got in): Bob's game uses
/// that car for hers, with her ped at the wheel, instead of making a second one on top of it. She
/// gets out and Bob gets in: it passes to him and is still one car in each game.
#[test]
fn a_car_both_games_have_is_used_not_copied() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let idb = rig.c(b).me();
    rig.until("Ann's ped at Bob's", |r| !r.c(b).remote_peds().is_empty());
    let spot = [105.0, 205.0, 30.0];
    let twin = rig.g(b).make_ambient(EntityKind::Vehicle, CAR, [106.0, 206.0, 30.0]);
    let car = {
        let mut g = rig.g(a);
        let c = g.make(EntityKind::Vehicle, CAR, spot, 0.0);
        g.local_vehicle = Some(c);
        g.walk(spot, 0.0, [0.0; 3]);
        c
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let at_bobs = |r: &Rig| r.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    let ped = rig.c(b).remote_peds()[0].1;
    rig.until("Bob's game shows it, with Ann at the wheel", |r| at_bobs(r).is_some_and(|c| r.g(b).entities[&ped].vehicle == Some((c, -1))));
    assert_eq!(at_bobs(&rig), Some(twin), "Bob's own car stands for Ann's");
    assert_eq!(rig.g(b).of_kind(EntityKind::Vehicle).len(), 1, "no copy made on top of it");
    assert_eq!(rig.g(b).adopted, vec![twin]);
    for i in 0..30 {
        rig.g(a).walk([105.0 + i as f32 * 0.5, 205.0, 30.0], 0.0, [10.0, 0.0, 0.0]);
        rig.run_for(10);
    }
    rig.until("the twin follows Ann's car", |r| dist(r.g(b).entities[&twin].pos, [119.5, 205.0, 30.0]) < 1.0);

    // Ann gets out, Bob gets in: the car passes to him, one car in each game still.
    rig.g(a).local_vehicle = None;
    rig.g(b).local_vehicle = Some(twin);
    rig.until("the car is Bob's", |r| r.c(a).entity_refs().iter().any(|(id, o, _)| *id == net && *o == idb));
    rig.run_for(200);
    assert_eq!(rig.g(a).of_kind(EntityKind::Vehicle).len(), 1);
    assert_eq!(rig.g(b).of_kind(EntityKind::Vehicle).len(), 1);
    assert_eq!(rig.c(a).entity_refs().len(), 1, "one networked car, not a second for Bob's twin");
    assert_eq!(rig.c(b).entity_refs().len(), 1);
}

/// Ann gets into a car where Bob's game has another model parked: Bob's parked car is removed and
/// a copy made, not one inside the other (ReVIved-MP's A95). The car Bob drove stays.
#[test]
fn a_parked_car_of_another_model_makes_room_for_a_copy() {
    const OTHER: u64 = 0x1111_2222_3333_4444;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    rig.until("Ann's ped at Bob's", |r| !r.c(b).remote_peds().is_empty());
    let spot = [105.0, 205.0, 30.0];
    let parked = rig.g(b).make_ambient(EntityKind::Vehicle, OTHER, [106.0, 205.0, 30.0]);
    // A car Bob drove and left beside the spot: his, kept.
    let bobs = rig.g(b).make_ambient(EntityKind::Vehicle, OTHER, [105.0, 206.5, 30.0]);
    rig.g(b).local_vehicle = Some(bobs);
    rig.run_for(100);
    rig.g(b).local_vehicle = None;
    let car = {
        let mut g = rig.g(a);
        let c = g.make(EntityKind::Vehicle, CAR, spot, 0.0);
        g.local_vehicle = Some(c);
        g.walk(spot, 0.0, [0.0; 3]);
        c
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    rig.until("Bob's game shows a copy", |r| r.c(b).entity_refs().iter().any(|(id, _, g)| *id == net && g.is_some()));
    let g = rig.g(b);
    assert!(!g.entities.contains_key(&parked), "the parked car of another model is gone");
    assert!(g.entities.contains_key(&bobs), "the car Bob drove stays");
    assert_eq!(g.of_kind(EntityKind::Vehicle).iter().filter(|(_, e)| e.model == CAR).count(), 1);
}

/// A car of Bob's game that stood for Ann's is the game's own: when the server drops Ann's record
/// of it, and when Bob leaves, it stays in Bob's game and can be damaged again (it is not deleted
/// as a copy would be).
#[test]
fn a_car_that_stood_for_anothers_is_kept_when_let_go() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let spot = [105.0, 205.0, 30.0];
    let twin = rig.g(b).make_ambient(EntityKind::Vehicle, CAR, [106.0, 205.0, 30.0]);
    let car = {
        let mut g = rig.g(a);
        let c = g.make(EntityKind::Vehicle, CAR, spot, 0.0);
        g.local_vehicle = Some(c);
        g.walk(spot, 0.0, [0.0; 3]);
        c
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    rig.until("Bob's twin stands for it", |r| r.c(b).entity_refs().iter().any(|(id, _, g)| *id == net && *g == Some(twin)));
    // Friendly fire is on by default: a copy stays damageable (its damage goes to its owner).
    assert!(!rig.g(b).guarded.contains(&twin), "damageable like a copy with friendly fire on");
    // The server drops the record: Bob's car stays, damageable again.
    rig.server.world.borrow_mut().delete_entity(net);
    rig.until("Bob's record is gone", |r| !r.c(b).entity_refs().iter().any(|(id, _, _)| *id == net));
    assert!(rig.g(b).entities.contains_key(&twin), "not deleted");
    assert!(!rig.g(b).guarded.contains(&twin));
    // Ann's car is networked again (she still drives it): the same twin stands for it again.
    rig.until("the twin stands for Ann's car again", |r| r.c(b).entity_refs().iter().any(|(id, _, g)| *id != net && *g == Some(twin)));
    assert_eq!(rig.g(b).of_kind(EntityKind::Vehicle).len(), 1);
    // Bob leaves: his car stays, damageable again.
    rig.clients[b].0.disconnect("bye");
    rig.run_for(100);
    assert!(rig.g(b).entities.contains_key(&twin), "not deleted on leaving");
    assert!(!rig.g(b).guarded.contains(&twin));
}

/// Bob hosts the shared population and shares a parked car of his game. Ann gets into her own car
/// of that model where it stands: Bob's shared car becomes the one that stands for Ann's (no longer
/// shared), so each game has one car there and one record of it.
#[test]
fn a_shared_ambient_car_can_stand_for_anothers() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let b = rig.add_sharing("Bob", [110.0, 200.0, 30.0]);
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    let a = rig.add_sharing("Ann", [100.0, 200.0, 30.0]);
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let idb = rig.c(b).me();
    rig.until("Bob hosts Ann", |r| r.c(a).role == vimp_client::Role::Follower(idb));
    // Each is shown whose game runs the shared world (their "whose area" bar).
    rig.until("both are told whose world it is", |r| {
        r.c(a).ui.compass.first().map(String::as_str) == Some("shared world: Bob's") && r.c(b).ui.compass.first().map(String::as_str) == Some("shared world: yours")
    });
    let spot = [105.0, 205.0, 30.0];
    let parked = rig.g(b).make_ambient(EntityKind::Vehicle, CAR, spot);
    let copy_at_anns = |r: &Rig| r.g(a).entities.iter().any(|(_, e)| e.model == CAR && !e.ambient);
    rig.until("Ann sees Bob's parked car", |r| copy_at_anns(r));
    let shared_net = rig.c(b).entity_refs().iter().find(|(_, _, g)| *g == Some(parked)).unwrap().0;
    let car = {
        let mut g = rig.g(a);
        let c = g.make(EntityKind::Vehicle, CAR, [105.5, 205.0, 30.0], 0.0);
        g.local_vehicle = Some(c);
        g.walk([105.5, 205.0, 30.0], 0.0, [0.0; 3]);
        c
    };
    rig.until("Ann's car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    rig.until("Bob's parked car stands for Ann's", |r| r.c(b).entity_refs().iter().any(|(id, _, g)| *id == net && *g == Some(parked)));
    rig.until("the shared record is gone at Ann's", |r| !r.c(a).entity_refs().iter().any(|(id, _, _)| *id == shared_net));
    rig.run_for(300);
    assert!(!rig.c(b).entity_refs().iter().any(|(id, _, _)| *id == shared_net), "no longer shared");
    assert_eq!(rig.g(b).of_kind(EntityKind::Vehicle).len(), 1, "Bob: one car");
    assert_eq!(rig.g(a).of_kind(EntityKind::Vehicle).len(), 1, "Ann: her own, the copy of Bob's gone");
}

/// Bob's game has a car of the model where Ann gets into hers, but someone of Bob's game sits at
/// its wheel; another empty car there is of another model: neither stands for Ann's, a copy is made
/// (the empty one of another model is removed first, as on the spot; the driven one stays).
#[test]
fn a_driven_or_other_model_car_is_not_taken_for_anothers() {
    const OTHER: u64 = 0x5151;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let spot = [105.0, 205.0, 30.0];
    let (driven, other) = {
        let mut g = rig.g(b);
        let driven = g.make_ambient(EntityKind::Vehicle, CAR, [105.5, 205.0, 30.0]);
        let driver = g.make_ambient(EntityKind::Ped, 0x6161, [105.5, 205.0, 30.0]);
        g.entities.get_mut(&driver).unwrap().vehicle = Some((driven, -1));
        let other = g.make_ambient(EntityKind::Vehicle, OTHER, [105.0, 205.5, 30.0]);
        (driven, other)
    };
    let car = {
        let mut g = rig.g(a);
        let c = g.make(EntityKind::Vehicle, CAR, spot, 0.0);
        g.local_vehicle = Some(c);
        g.walk(spot, 0.0, [0.0; 3]);
        c
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    rig.until("Bob has a copy", |r| r.c(b).entity_refs().iter().any(|(id, _, g)| *id == net && g.is_some()));
    let copy = rig.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2).unwrap();
    assert!(copy != driven && copy != other, "a copy, not one of Bob's cars");
    assert!(rig.g(b).adopted.is_empty());
    assert!(rig.g(b).entities.contains_key(&driven), "a driven car is never removed");
    assert!(!rig.g(b).entities.contains_key(&other));
    assert_eq!(rig.g(b).of_kind(EntityKind::Vehicle).len(), 2);
}

/// Remote motion: tasks mode replays a jump detected from the sender's upward speed and stands
/// a stopped player; `remote_motion = place` and `vehicle_smoothing = 0` are the old placement.
#[test]
fn remote_motion_modes_and_jumps() {
    use vimp_client::{MotionConfig, RemoteMotion};
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    let place = MotionConfig { remote_motion: RemoteMotion::Place, vehicle_blend: false, vehicle_smoothing: false, ..Default::default() };
    let c = rig.add_with(ClientConfig { name: "Cid".into(), motion: place, ..Default::default() }, [120.0, 200.0, 30.0]);
    rig.until("all joined", |r| [a, b, c].iter().all(|&i| r.c(i).phase == Phase::Ready));
    let ida = rig.c(a).me();
    let ped_of = |r: &Rig, i: usize| r.c(i).remote_peds().into_iter().find(|(id, _)| *id == ida).map(|p| p.1);
    rig.until("Ann's ped at Bob's and Cid's", |r| ped_of(r, b).is_some() && ped_of(r, c).is_some());
    let (pb, pc) = (ped_of(&rig, b).unwrap(), ped_of(&rig, c).unwrap());

    // Ann walks at 1.5 m/s, then jumps (4 m/s up), then stands.
    for i in 0..30 {
        rig.g(a).walk([100.0 + i as f32 * 0.03, 200.0, 30.0], 0.5, [1.5, 0.0, 0.0]);
        rig.run_for(10);
    }
    rig.g(a).walk([101.0, 200.0, 30.3], 0.5, [1.5, 0.0, 4.0]);
    rig.run_for(60);
    rig.g(a).walk([101.0, 200.0, 30.0], 0.5, [0.0, 0.0, 0.0]);
    rig.until("Bob's copy jumped and stands where Ann stands", |r| {
        let g = r.g(b);
        let e = &g.entities[&pb];
        e.jumps >= 1 && dist(e.pos, [101.0, 200.0, 30.0]) < 0.3
    });
    rig.run_for(300);
    {
        let g = rig.g(b);
        let e = &g.entities[&pb];
        assert_eq!(e.jumps, 1, "one jump, not one per packet: {e:?}");
        assert!(e.tasks >= 2, "{e:?}");
        assert!((e.heading - 0.5).abs() < 0.01, "faces Ann's way: {e:?}");
    }
    {
        let g = rig.g(c);
        let e = &g.entities[&pc];
        assert_eq!((e.tasks, e.jumps), (0, 0), "place mode: no tasks, no jumps: {e:?}");
        assert!(e.drives > 10, "placed every frame: {e:?}");
        assert!(dist(e.pos, [101.0, 200.0, 30.0]) < 0.3, "{e:?}");
    }

    // Ann drives: Bob's copy is steered by velocity, Cid's placed.
    let car = {
        let mut g = rig.g(a);
        let car = g.make(EntityKind::Vehicle, CAR, [101.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        car
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let copy = |r: &Rig, i: usize| r.c(i).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    rig.until("both have a copy", |r| copy(r, b).is_some() && copy(r, c).is_some());
    for i in 0..30 {
        rig.g(a).walk([101.0 + i as f32 * 0.2, 200.0, 30.0], 0.0, [20.0, 0.0, 0.0]);
        rig.run_for(10);
    }
    rig.until("the copies follow", |r| {
        let (cb, cc) = (copy(r, b).unwrap(), copy(r, c).unwrap());
        dist(r.g(b).entities[&cb].pos, [106.8, 200.0, 30.0]) < 1.0 && dist(r.g(c).entities[&cc].pos, [106.8, 200.0, 30.0]) < 1.0
    });
    let (cb, cc) = (copy(&rig, b).unwrap(), copy(&rig, c).unwrap());
    assert!(rig.g(b).entities[&cb].steers > 0);
    assert!(rig.g(c).entities[&cc].drives > 10, "vehicle_motion = place: put where its driver is every frame");
}

#[test]
fn hash_mismatch_password_and_full_server_are_refused() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: true }), ServerConfig::default());
    let a = rig.add("Ann", [0.0; 3], "");
    rig.until("refused", |r| matches!(&r.c(a).phase, Phase::Failed(w) if w.contains("hash")));

    let mut rig = Rig::new(Box::new(OneResource { data: Vec::new(), lie: false }), ServerConfig { password: "pw".into(), max_clients: 1, ..Default::default() });
    let a = rig.add("Ann", [0.0; 3], "nope");
    rig.until("wrong password", |r| matches!(&r.c(a).phase, Phase::Failed(w) if w.contains("wrong password")));
    let b = rig.add("Bob", [0.0; 3], "pw");
    rig.until("Bob in (an empty file downloads too)", |r| r.c(b).phase == Phase::Ready);
    let c = rig.add("Cat", [0.0; 3], "pw");
    rig.until("full", |r| matches!(&r.c(c).phase, Phase::Failed(w) if w.contains("full")));
}

#[test]
fn listen_server_getinfo_and_rcon() {
    let mut rig = Rig::new(Box::new(OneResource { data: Vec::new(), lie: false }), ServerConfig { hostname: "test box".into(), ..Default::default() });
    rig.server.rcon_password = "letmein".into();
    let mut probe = vimp_net::Host::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = rig.server.local_addr();
    probe.send_oob(addr, b"getinfo abc");
    probe.send_oob(addr, b"rcon letmein status");
    probe.send_oob(addr, b"rcon wrong status");
    let mut replies = Vec::new();
    let t = Instant::now();
    while replies.len() < 3 && t.elapsed() < Duration::from_secs(5) {
        rig.step();
        probe.update(Instant::now());
        while let Some(e) = probe.poll() {
            if let vimp_net::Event::Oob(_, d) = e {
                replies.push(String::from_utf8_lossy(&d).into_owned());
            }
        }
    }
    assert!(replies.iter().any(|r| r.starts_with("infoResponse") && r.contains("test box") && r.contains("\\challenge\\abc")), "{replies:?}");
    assert!(replies.iter().any(|r| r.starts_with("print test box - 0 / 32 players")), "{replies:?}");
    assert!(replies.iter().any(|r| r == "print Invalid password."), "{replies:?}");
}

/// Sends `texts` out of band and collects the answers for up to 2 s.
fn ask(rig: &mut Rig, probe: &mut vimp_net::Host, texts: &[&str], want: usize) -> Vec<String> {
    let addr = rig.server.local_addr();
    for t in texts {
        probe.send_oob(addr, t.as_bytes());
    }
    let mut replies = Vec::new();
    let t = Instant::now();
    while replies.len() < want && t.elapsed() < Duration::from_secs(2) {
        rig.step();
        probe.update(Instant::now());
        while let Some(e) = probe.poll() {
            if let vimp_net::Event::Oob(_, d) = e {
                replies.push(String::from_utf8_lossy(&d).into_owned());
            }
        }
    }
    replies
}

#[test]
fn status_query_beside_a_normal_join() {
    use vimp_proto::status::{ServerInfo, query};
    let cfg = ServerConfig { hostname: "browse me".into(), password: "pw".into(), max_clients: 4, ..Default::default() };
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), cfg);
    let mut probe = vimp_net::Host::client("127.0.0.1:0".parse().unwrap()).unwrap();
    // A launcher's padded query, an old tool's bare one, and packets no server knows: those get
    // no answer and change nothing.
    let q = query("launch1");
    let replies = ask(&mut rig, &mut probe, &[&q, "getinfo old7", "getstatus", "\u{1}\u{2}junk"], 2);
    let infos: Vec<ServerInfo> = replies.iter().filter_map(|r| ServerInfo::decode(r)).collect();
    assert_eq!(infos.len(), 2, "{replies:?}");
    let new = infos.iter().find(|i| i.challenge == "launch1").expect("padded query answered");
    assert_eq!((new.hostname.as_str(), new.clients, new.max_clients), ("browse me", 0, 4));
    assert_eq!(new.protocol, Some(vimp_proto::PROTOCOL_VERSION));
    assert_eq!(new.password, Some(true));
    assert!(!new.version.is_empty());
    assert!(infos.iter().any(|i| i.challenge == "old7"), "bare query answered");
    assert!(replies.iter().all(|r| r.len() <= q.len()), "no answer larger than the padded question");
    assert!(replies.iter().all(|r| r.starts_with("infoResponse\n\\hostname\\browse me\\clients\\")), "the old key order is kept");

    // An ordinary client (the plugin's join path, unchanged) joins as before, queries keep
    // coming in while it does, and the count follows.
    let a = rig.add("Ann", [0.0; 3], "pw");
    for i in 0..200 {
        if i % 20 == 0 {
            probe.send_oob(rig.server.local_addr(), query("mid").as_bytes());
        }
        rig.step();
        if rig.c(a).phase == Phase::Ready {
            break;
        }
    }
    assert_eq!(rig.c(a).phase, Phase::Ready);
    let replies = ask(&mut rig, &mut probe, &[&query("after")], 1);
    let after = replies.iter().filter_map(|r| ServerInfo::decode(r)).find(|i| i.challenge == "after").expect("answer after the join");
    assert_eq!(after.clients, 1);
    let mut rig2 = Rig::new(Box::new(OneResource { data: Vec::new(), lie: false }), ServerConfig::default());
    let r = ask(&mut rig2, &mut probe, &[&query("o")], 1);
    assert_eq!(r.iter().filter_map(|r| ServerInfo::decode(r)).find(|i| i.challenge == "o").and_then(|i| i.password), Some(false));
}

/// The launcher's way in: a session file and token (as the launcher writes them) are taken once
/// and the client joins the password server they name; without a session nothing is joined.
#[test]
fn join_through_a_launcher_session() {
    use vimp_client::session::{self, Taken};
    use vimp_proto::session::{ENV_FILE, ENV_TOKEN, Session, SessionMode};
    let cfg = ServerConfig { password: "pw".into(), ..Default::default() };
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), cfg);
    let dir = std::env::temp_dir().join(format!("vimp-loopback-session-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vimp-session.txt");
    let s = Session::new(SessionMode::Join { target: rig.server.local_addr().to_string(), password: "pw".into() }, session::now_s());
    std::fs::write(&file, s.encode()).unwrap();
    let (token, path) = (s.token.clone(), file.display().to_string());
    let env = move |k: &str| match k {
        ENV_TOKEN => Some(token.clone()),
        ENV_FILE => Some(path.clone()),
        _ => None,
    };
    let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, [0.0; 3])));
    let mut c = Client::new(ClientConfig { name: "Eve".into(), ..Default::default() }, game.clone(), Box::new(NoClientScripts));
    let Taken::Session(taken) = session::take_from_env(&env, session::now_s()) else { panic!("no session") };
    assert!(session::join(&mut c, &taken));
    rig.clients.push((c, game));
    let i = rig.clients.len() - 1;
    rig.until("joined through the session", |r| r.c(i).phase == Phase::Ready);
    assert!(!file.exists(), "the session is used once");
    assert!(matches!(session::take_from_env(&env, session::now_s()), Taken::Refused(_)));
    // No session: story mode, nothing on the network.
    assert_eq!(session::take_from_env(&|_| None, session::now_s()), Taken::None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn room_code_join_through_rendezvous() {
    // The rendezvous service, the server registering with it, a client joining by room code.
    let mut rv_host = vimp_net::Host::server("127.0.0.1:0".parse().unwrap(), 0).unwrap();
    let rv_addr = rv_host.local_addr().unwrap();
    let mut rv = vimp_net::punch::Rendezvous::new(7);
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    rig.server.rendezvous = Some(rv_addr);
    let pump_rv = |rv_host: &mut vimp_net::Host, rv: &mut vimp_net::punch::Rendezvous| {
        let now = Instant::now();
        rv_host.update(now);
        while let Some(e) = rv_host.poll() {
            if let vimp_net::Event::Oob(from, d) = e {
                for (to, reply) in rv.handle(from, &String::from_utf8_lossy(&d), now) {
                    rv_host.send_oob(to, reply.as_bytes());
                }
            }
        }
    };
    let t = Instant::now();
    while rig.server.room_code.is_none() && t.elapsed() < Duration::from_secs(5) {
        rig.step();
        pump_rv(&mut rv_host, &mut rv);
    }
    let code = rig.server.room_code.clone().expect("the server got a room code");
    assert_eq!(code.len(), 6);
    let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, [0.0; 3])));
    let cfg = ClientConfig { name: "Dee".into(), rendezvous: Some(rv_addr), ..Default::default() };
    let mut c = Client::new(cfg, game.clone(), Box::new(NoClientScripts));
    c.join(&code.to_lowercase());
    rig.clients.push((c, game));
    let i = rig.clients.len() - 1;
    let t = Instant::now();
    while rig.c(i).phase != Phase::Ready && t.elapsed() < Duration::from_secs(10) {
        rig.step();
        pump_rv(&mut rv_host, &mut rv);
    }
    assert_eq!(rig.c(i).phase, Phase::Ready, "joined by room code {code}");
    // An unknown code fails cleanly.
    let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, [0.0; 3])));
    let mut c = Client::new(ClientConfig { rendezvous: Some(rv_addr), ..Default::default() }, game.clone(), Box::new(NoClientScripts));
    c.join(if code == "ZZZZZZ" { "YYYYYY" } else { "ZZZZZZ" });
    rig.clients.push((c, game));
    let j = rig.clients.len() - 1;
    let t = Instant::now();
    while !matches!(rig.c(j).phase, Phase::Failed(_)) && t.elapsed() < Duration::from_secs(10) {
        rig.step();
        pump_rv(&mut rv_host, &mut rv);
    }
    assert!(matches!(&rig.c(j).phase, Phase::Failed(w) if w.to_lowercase().contains("room")), "{:?}", rig.c(j).phase);
}

#[allow(dead_code)]
/// A vehicle another plugin spawned (VI Menu), handed over with `network_entity`: announced with
/// EntityCreate, owned by its spawner, copied in the other game while parked (nobody drives it),
/// and deleted for everyone when the plugin deletes it.
#[test]
fn shared_spawn_is_networked_while_parked() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    let car = rig.g(a).make(EntityKind::Vehicle, CAR, [104.0, 200.0, 30.0], 1.5);
    assert!(!rig.clients[a].0.network_entity(car, EntityKind::Vehicle), "refused before joining");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let ida = rig.c(a).me();
    assert!(rig.clients[a].0.network_entity(car, EntityKind::Vehicle));
    assert!(rig.clients[a].0.network_entity(car, EntityKind::Vehicle), "a repeat is harmless");
    rig.until("the parked car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let (net, owner, _) = rig.c(a).entity_refs().into_iter().find(|(_, _, g)| *g == Some(car)).unwrap();
    assert_eq!(owner, ida);
    assert_eq!(rig.c(a).entity_refs().len(), 1, "announced once");
    assert!(rig.g(a).entities.contains_key(&car), "Ann's car is hers, not replaced");
    rig.until("Bob has a copy where it is parked", |r| {
        let refs = r.c(b).entity_refs();
        let Some((_, _, Some(copy))) = refs.iter().find(|(id, _, _)| *id == net).copied() else { return false };
        r.g(b).entities.get(&copy).is_some_and(|e| e.model == CAR && dist(e.pos, [104.0, 200.0, 30.0]) < 0.5)
    });
    assert_eq!(rig.g(b).of_kind(EntityKind::Vehicle).len(), 1);
    // The plugin deletes it (VI Menu's "replace last"): gone for Bob too.
    rig.g(a).entities.remove(&car);
    rig.until("Bob's copy is gone", |r| r.g(b).of_kind(EntityKind::Vehicle).is_empty() && !r.c(b).entity_refs().iter().any(|(id, _, _)| *id == net));
    assert!(rig.c(a).entity_refs().is_empty());
}

/// Bob drives a car into Ann's copy: the game here ties the damage to nobody, but Bob's car went
/// by fast and close, so it is his to report (with no weapon), and Ann's game applies it. A copy
/// hurt with nobody near and no shot fired is put back and nothing is sent.
#[test]
fn damage_from_a_car_reaches_its_victim() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [140.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let ida = rig.c(a).me();
    let ped_of = |r: &Rig| r.c(b).remote_peds().into_iter().find(|(p, _)| *p == ida).map(|p| p.1);
    rig.until("Bob has Ann's copy", |r| ped_of(r).is_some());
    let ped = ped_of(&rig).unwrap();
    rig.run_for(100);
    // Nobody near, nothing fired: a drop at Bob's is put back and not sent.
    rig.g(b).hurt(ped, 30, [0, 0]);
    rig.run_for(500);
    assert_eq!(rig.g(a).local.health, 200);
    assert_eq!(rig.g(b).entities[&ped].health, 200, "put back");
    // Bob drives by at 15 m/s, 4 m from her copy; it loses 120 there.
    {
        let mut g = rig.g(b);
        let car = g.make(EntityKind::Vehicle, 0xB0B, [104.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        g.local.pos = [104.0, 200.0, 30.0];
        g.local.speed = 15.0;
    }
    rig.run_for(100);
    rig.g(b).hurt(ped, 120, [0, 0]);
    rig.until("Ann took 120 from Bob's car", |r| r.g(a).local.health == 80);
    let g = rig.g(a);
    let me = g.player.unwrap();
    assert_eq!(g.entities[&me].damage_taken.len(), 1, "once");
    assert_eq!((g.entities[&me].damage_taken[0].0, g.entities[&me].damage_taken[0].2), (120, 0), "no weapon: a car");
    drop(g);
    // A second ram kills her: everyone is told who did it (the death announcer, their A89).
    rig.run_for(300);
    rig.g(b).hurt(ped, 100, [0, 0]);
    rig.until("Ann is dead", |r| r.g(a).local.health <= 0);
    let said = |r: &Rig, i: usize| r.c(i).ui.chat.iter().any(|l| l.text == "Bob killed Ann");
    rig.until("both are told Bob killed Ann", |r| said(r, a) && said(r, b));
}

/// 2026-12-09: the guest shot a traffic car and the host's own car blew up. Bob shoots at
/// something else while the copy of Ann's car beside it is wrecked in his game (the game's record
/// naming Bob): nothing is sent, Ann's car is untouched, and Bob's copy is made again. Bob then
/// shoots at the copy itself: that damage reaches Ann's car.
#[test]
fn a_shot_at_something_else_does_not_hurt_another_players_car() {
    use vimp_proto::flags;
    const PISTOL: u32 = 0x1B06_D571;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let car = rig.g(a).make(EntityKind::Vehicle, CAR, [104.0, 200.0, 30.0], 0.0);
    rig.g(a).entities.get_mut(&car).unwrap().health = 1000;
    assert!(rig.clients[a].0.network_entity(car, EntityKind::Vehicle));
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let copy_of = |r: &Rig| r.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    rig.until("Bob's copy has the car's health", |r| copy_of(r).is_some_and(|c| r.g(b).entities.get(&c).is_some_and(|e| e.health == 1000)));
    let copy = copy_of(&rig).unwrap();
    let bob = rig.g(b).player.unwrap();
    // Bob fires up the road, away from Ann's car; the traffic car he hit blows up and wrecks
    // the copy beside it in his game.
    {
        let mut g = rig.g(b);
        g.local.weapon = PISTOL;
        g.local.aim = [140.0, 230.0, 30.5];
        g.local.flags |= flags::AIMING | flags::SHOOTING;
    }
    rig.run_for(200);
    rig.g(b).hurt(copy, 1000, bob);
    rig.run_for(200);
    rig.g(b).local.flags &= !(flags::AIMING | flags::SHOOTING);
    rig.run_for(800);
    assert_eq!(rig.g(a).entities[&car].health, 1000, "nothing reached Ann's car");
    assert!(rig.g(a).entities[&car].damage_taken.is_empty());
    rig.until("Bob's copy is made again, whole", |r| copy_of(r).is_some_and(|c| c != copy && r.g(b).entities.get(&c).is_some_and(|e| e.health == 1000)));
    // Bob fires at the copy itself: Ann's car takes it.
    let copy = copy_of(&rig).unwrap();
    {
        let mut g = rig.g(b);
        g.local.aim = [104.0, 200.0, 30.5];
        g.local.flags |= flags::AIMING | flags::SHOOTING;
    }
    rig.run_for(100);
    rig.g(b).hurt(copy, 50, bob);
    rig.until("Ann's car took 50", |r| r.g(a).entities[&car].health == 950);
    rig.g(b).local.flags &= !(flags::AIMING | flags::SHOOTING);
}

/// 2026-12-09: a car the game took away (a wreck cleared) still read, by its old reference, as a
/// dead car at the origin, and was sent so: its copies blew up (the host's car, after it had passed
/// to the guest) and were culled there. Now it is not sent, and once it stays gone it is let go
/// for everyone; the copy never dies for it.
#[test]
fn a_car_gone_from_its_owners_game_is_let_go_not_blown_up() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    // Ann drives a car (networked as her vehicle, not a plugin's spawn) and gets out.
    let spot = [104.0, 205.0, 30.0];
    let car = {
        let mut g = rig.g(a);
        let c = g.make(EntityKind::Vehicle, CAR, spot, 0.0);
        g.local_vehicle = Some(c);
        c
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    rig.g(a).local_vehicle = None;
    let copy_of = |r: &Rig| r.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    rig.until("Bob has a copy", |r| copy_of(r).is_some());
    rig.run_for(300);
    let copy = copy_of(&rig).unwrap();
    // Ann's game takes the car away; its reference reads as a dead car at the origin.
    {
        let mut g = rig.g(a);
        g.entities.remove(&car);
        g.ghosts.insert(car);
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(1500) {
        rig.run_for(50);
        let g = rig.g(b);
        if let Some(e) = g.entities.get(&copy) {
            assert!(e.health > 0, "the copy was not killed for it");
            assert!(dist(e.pos, spot) < 1.0, "nor moved to the origin: {:?}", e.pos);
        }
    }
    rig.until("let go for everyone", |r| !r.c(a).entity_refs().iter().any(|(id, _, _)| *id == net) && copy_of(r).is_none());
    assert!(!rig.g(b).entities.contains_key(&copy), "the copy is removed");
}

/// 2026-12-09: a wreck's copy lay 18 m from where its owner's game had it (thrown by its own
/// explosion, then left where it fell). It is put where its owner's wreck is.
#[test]
fn a_wrecks_copy_lies_where_its_owners_does() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let car = rig.g(a).make(EntityKind::Vehicle, CAR, [104.0, 205.0, 30.0], 0.0);
    assert!(rig.clients[a].0.network_entity(car, EntityKind::Vehicle));
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let copy_of = |r: &Rig| r.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    rig.until("Bob has a copy", |r| copy_of(r).is_some());
    let copy = copy_of(&rig).unwrap();
    // It blows up in Ann's game and lands 18 m off.
    {
        let mut g = rig.g(a);
        let e = g.entities.get_mut(&car).unwrap();
        e.health = 0;
        e.pos = [119.0, 215.0, 30.0];
    }
    rig.until("Bob's copy is a wreck where Ann's is", |r| r.g(b).entities.get(&copy).is_some_and(|e| e.health <= 0 && dist(e.pos, [119.0, 215.0, 30.0]) < 0.5));
}

/// Ann's game stops dead (no goodbye) and she joins again under her name from the same address:
/// the server lets the new connection take her place at once, so Bob never sees two of her (it
/// waited for the 10 s timeout before). Another name is not affected.
#[test]
fn a_crashed_player_rejoining_takes_its_old_place() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let old = rig.c(a).me();
    // A process crash also stops its UDP worker. Dropping the client sends no goodbye.
    drop(rig.clients.remove(a));
    let b = b - 1;
    rig.run_for(1800);
    assert!(rig.c(b).world.borrow().players.contains_key(&old), "not timed out yet (10 s)");
    let t = Instant::now();
    let a2 = rig.add("ann", [100.0, 200.0, 30.0], "");
    rig.until("Ann is back", |r| r.c(a2).phase == Phase::Ready);
    rig.until("Bob sees one Ann", |r| {
        let w = r.c(b).world.borrow();
        // One of her, the new one (named "ann"; the id may be the same, the lowest free).
        w.players.values().filter(|p| p.name.eq_ignore_ascii_case("ann")).count() == 1 && w.players.values().any(|p| p.name == "ann")
    });
    assert!(t.elapsed() < Duration::from_secs(5), "at once, not after the timeout");
}

/// A death with nobody to blame (or long after the last hit) is announced as "died"; with
/// `sv_deathMessages 0` nothing is said.
#[test]
fn a_death_with_nobody_to_blame_is_just_a_death() {
    for on in [true, false] {
        let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig { death_messages: on, ..Default::default() });
        let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
        let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
        rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
        rig.run_for(100);
        {
            let mut g = rig.g(a);
            g.local.health = 0;
            g.local.flags |= vimp_proto::flags::DEAD;
        }
        rig.run_for(400);
        let lines: Vec<String> = rig.c(b).ui.chat.iter().map(|l| l.text.clone()).collect();
        assert_eq!(lines.iter().any(|t| t == "Ann died"), on, "{lines:?}");
        assert!(!lines.iter().any(|t| t.contains("killed")));
    }
}

/// Gadget use reaches copies: Ann's flashlight lit, her binoculars raised (aiming with them) and
/// her fishing rod's item-interaction state show on Bob's copy of her, and go again when she stops.
#[test]
fn gadget_use_reaches_copies() {
    use vimp_proto::flags;
    const FLASHLIGHT: u32 = 0xEBA4_BBDE;
    const BINOCULARS: u32 = 0xA120_AF7B;
    const ROD: u32 = 0xCCCA_787D;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let ida = rig.c(a).me();
    rig.until("Bob has Ann's ped", |r| r.c(b).remote_peds().into_iter().any(|(p, _)| p == ida));
    let ped = rig.c(b).remote_peds().into_iter().find(|(p, _)| *p == ida).unwrap().1;

    // The flashlight, lit.
    {
        let mut g = rig.g(a);
        g.local.weapon = FLASHLIGHT;
        g.local.flags |= flags::LIGHT_ON;
    }
    rig.until("Bob's copy holds the flashlight, lit", |r| {
        let e = &r.g(b).entities[&ped];
        e.weapon == FLASHLIGHT && e.gadget == (true, 0)
    });
    let calls = rig.g(b).entities[&ped].gadget_calls;
    rig.run_for(300);
    assert_eq!(rig.g(b).entities[&ped].gadget_calls, calls, "said once, not every frame");
    rig.g(a).local.flags &= !flags::LIGHT_ON;
    rig.until("dark again", |r| r.g(b).entities[&ped].gadget == (false, 0));

    // The binoculars raised: aiming with them, at Ann's aim.
    {
        let mut g = rig.g(a);
        g.local.weapon = BINOCULARS;
        g.local.flags |= flags::AIMING;
        g.local.aim = [100.0, 260.0, 35.0];
    }
    rig.until("Bob's copy raises the binoculars at Ann's aim", |r| {
        let e = &r.g(b).entities[&ped];
        e.weapon == BINOCULARS && e.aiming_at.is_some_and(|p| dist(p, [100.0, 260.0, 35.0]) < 0.1)
    });
    rig.g(a).local.flags &= !flags::AIMING;
    rig.until("lowered", |r| r.g(b).entities[&ped].aiming_at.is_none());

    // The rod: its item-interaction states, then none.
    {
        let mut g = rig.g(a);
        g.local.weapon = ROD;
        g.local.item_state = 0x45F9_C754;
    }
    rig.until("Bob's copy gets the rod's state", |r| {
        let e = &r.g(b).entities[&ped];
        e.weapon == ROD && e.gadget == (false, 0x45F9_C754)
    });
    rig.g(a).local.item_state = 0x4C21_7567;
    rig.until("the next state", |r| r.g(b).entities[&ped].gadget.1 == 0x4C21_7567);
    rig.g(a).local.item_state = 0;
    rig.until("no item interaction", |r| r.g(b).entities[&ped].gadget.1 == 0);
}

/// Combat (FiveM's model): Ann's weapon and aim show on her copy at Bob's and her shots are
/// replayed there; Bob shooting Ann's copy sends the damage to Ann, whose game applies it and whose
/// health comes back to Bob's copy; Ann dies and her copy dies. `sv_friendlyFire 0` stops damage.
#[test]
fn combat_weapons_shots_damage_and_death() {
    use vimp_proto::flags;
    const PISTOL: u32 = 0x1B06_D571;
    for friendly_fire in [true, false] {
        let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig { friendly_fire, ..Default::default() });
        let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
        let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
        rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
        let (ida, idb) = (rig.c(a).me(), rig.c(b).me());
        let ped_of = |r: &Rig, i: usize, id: u16| r.c(i).remote_peds().into_iter().find(|(p, _)| *p == id).map(|p| p.1);
        rig.until("each has the other's ped", |r| ped_of(r, b, ida).is_some() && ped_of(r, a, idb).is_some());
        let ped = ped_of(&rig, b, ida).unwrap();
        let bob_at_ann = ped_of(&rig, a, idb).unwrap();

        // Ann draws a pistol and aims at Bob.
        {
            let mut g = rig.g(a);
            g.local.weapon = PISTOL;
            g.local.flags |= flags::AIMING;
            g.local.aim = [110.0, 200.0, 30.5];
        }
        rig.until("Bob's copy of Ann holds the pistol and aims at Bob", |r| {
            let g = r.g(b);
            let e = &g.entities[&ped];
            e.weapon == PISTOL && e.aiming_at.is_some_and(|p| dist(p, [110.0, 200.0, 30.5]) < 0.1)
        });
        assert!((rig.g(b).entities[&ped].heading + std::f32::consts::FRAC_PI_2).abs() < 0.01, "faces east, toward Bob");

        // Ann fires for 200 ms: her shots are replayed from her copy, capped at 20 a second.
        rig.g(a).local.flags |= flags::SHOOTING;
        rig.run_for(200);
        rig.g(a).local.flags &= !flags::SHOOTING;
        rig.until("shots replayed", |r| !r.g(b).entities[&ped].shots.is_empty());
        rig.run_for(100);
        {
            let g = rig.g(b);
            let shots = &g.entities[&ped].shots;
            assert!(shots.len() <= 6, "capped: {}", shots.len());
            let (from, to, w) = shots[0];
            assert_eq!(w, PISTOL);
            assert!(dist(to, [110.0, 200.0, 30.5]) < 0.1, "at Ann's aim: {to:?}");
            assert!(dist(from, [100.8, 200.0, 30.5]) < 0.2, "from her copy's muzzle: {from:?}");
        }

        // Bob shoots Ann's copy for 40: Ann's game applies it (attacker: Bob's ped there).
        let bob = rig.g(b).player.unwrap();
        rig.g(b).hurt(ped, 40, bob);
        if !friendly_fire {
            rig.run_for(400);
            assert_eq!(rig.g(a).local.health, 200, "sv_friendlyFire 0: no damage passes");
            continue;
        }
        rig.until("Ann took 40 from Bob", |r| r.g(a).local.health == 160);
        {
            let g = rig.g(a);
            let me = g.player.unwrap();
            assert_eq!(g.entities[&me].damage_taken, vec![(40, bob_at_ann, 0)], "once, from Bob's ped");
        }
        rig.until("Bob's copy shows Ann's health", |r| r.g(b).entities[&ped].health == 160);
        // Someone else (an NPC in Bob's game) hurts the copy: not Bob's to report.
        let npc = rig.g(b).make(EntityKind::Ped, 7, [105.0, 205.0, 30.0], 0.0);
        rig.g(b).hurt(ped, 30, npc);
        rig.run_for(300);
        assert_eq!(rig.g(a).local.health, 160);

        // Ann dies in her game: her copy dies at Bob's.
        {
            let mut g = rig.g(a);
            g.local.health = 0;
            g.local.flags |= flags::DEAD;
        }
        rig.until("Bob's copy of Ann is dead", |r| r.g(b).entities.get(&ped).is_some_and(|e| e.health <= 0));
        // Ann respawns: her copy comes back alive.
        {
            let mut g = rig.g(a);
            g.local.health = 200;
            g.local.flags &= !flags::DEAD;
        }
        rig.until("a live copy of Ann again", |r| ped_of(r, b, ida).is_some_and(|p| r.g(b).entities.get(&p).is_some_and(|e| e.health > 0)));
    }
}

/// Population sync (OneSync's): Ann and Bob are near each other, so the server makes Ann (lower
/// id) the population host. Bob's game makes no population and loses its own ambient ped; Bob
/// sees Ann's ambient peds and her ambient car, driven by its driver's clone. Far ones are not
/// shared. Bob hurts a clone: Ann's ped takes it; it dies at Ann's: its clone dies. Ann's game
/// drops the car: Bob's clone goes.
#[test]
fn population_is_shared_by_the_nearest_host() {
    const PED: u64 = 0x1111;
    const DRIVER: u64 = 0x2222;
    const FAR: u64 = 0x3333;
    const BOBS: u64 = 0x4444;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_sharing("Ann", [100.0, 200.0, 30.0]);
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add_sharing("Bob", [150.0, 200.0, 30.0]);
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    let ida = rig.c(a).me();
    let (p1, car, driver) = {
        let mut g = rig.g(a);
        let p1 = g.make_ambient(EntityKind::Ped, PED, [155.0, 205.0, 30.0]);
        let car = g.make_ambient(EntityKind::Vehicle, CAR, [160.0, 200.0, 30.0]);
        let driver = g.make_ambient(EntityKind::Ped, DRIVER, [160.0, 200.0, 30.0]);
        g.entities.get_mut(&driver).unwrap().vehicle = Some((car, -1));
        g.make_ambient(EntityKind::Ped, FAR, [400.0, 200.0, 30.0]);
        (p1, car, driver)
    };
    let bobs = rig.g(b).make_ambient(EntityKind::Ped, BOBS, [152.0, 202.0, 30.0]);
    rig.until("roles: Ann hosts Bob", |r| r.c(a).role == vimp_client::Role::Host(vec![r.c(b).me()]) && r.c(b).role == vimp_client::Role::Follower(ida));
    let clone_of = |r: &Rig, model: u64| r.g(b).entities.iter().find(|(_, e)| e.model == model && !e.ambient).map(|(k, _)| *k);
    rig.until("Bob has Ann's ped, car and driver, the driver at the wheel", |r| {
        let (Some(_), Some(c), Some(d)) = (clone_of(r, PED), clone_of(r, CAR), clone_of(r, DRIVER)) else { return false };
        r.g(b).entities[&d].vehicle == Some((c, -1))
    });
    assert!(clone_of(&rig, FAR).is_none(), "beyond the radius: not shared");
    rig.until("Bob's own ambient ped is gone", |r| !r.g(b).entities.contains_key(&bobs));
    assert!(rig.g(b).suppressed > 0, "Bob's game makes no population");
    assert_eq!(rig.g(a).suppressed, 0, "Ann's does");
    assert!(rig.g(a).entities.contains_key(&p1) && rig.g(a).entities.contains_key(&driver), "Ann keeps her own");

    // Bob shoots Ann's ped's clone: Ann's ped takes it.
    let pc = clone_of(&rig, PED).unwrap();
    let bob = rig.g(b).player.unwrap();
    rig.run_for(100);
    rig.g(b).hurt(pc, 30, bob);
    rig.until("Ann's ped took 30", |r| r.g(a).entities[&p1].health == 170);
    // It dies at Ann's: the clone dies at Bob's.
    rig.g(a).entities.get_mut(&p1).unwrap().health = 0;
    rig.until("the clone died", |r| r.g(b).entities.get(&pc).is_some_and(|e| e.health <= 0));

    // Ann's game despawns the car and its driver: their clones go.
    {
        let mut g = rig.g(a);
        g.entities.remove(&car);
        g.entities.remove(&driver);
    }
    rig.until("Bob's car and driver clones are gone", |r| clone_of(r, CAR).is_none() && clone_of(r, DRIVER).is_none());
}

/// Police across players with shared population: Ann hosts, Bob follows. While Ann is wanted
/// Bob's game gives him no stars of his own; when Bob is wanted Ann's officer is sent after Bob's
/// copy there, and the rounds it fires (counted by its ammo) are fired at Bob by its copy in his
/// game, hurting him.
#[test]
fn police_chase_a_wanted_follower_in_both_games() {
    const COP: u64 = 0xC0B;
    const PISTOL: u32 = 0x1B06_D571;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_sharing("Ann", [100.0, 200.0, 30.0]);
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add_sharing("Bob", [150.0, 200.0, 30.0]);
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    let (ida, idb) = (rig.c(a).me(), rig.c(b).me());
    rig.g(a).wanted = Some(0);
    rig.g(b).wanted = Some(0);
    let cop = {
        let mut g = rig.g(a);
        let cop = g.make_ambient(EntityKind::Ped, COP, [140.0, 200.0, 30.0]);
        let e = g.entities.get_mut(&cop).unwrap();
        (e.police, e.weapon, e.ammo) = (true, PISTOL, Some(30));
        cop
    };
    rig.until("roles: Ann hosts Bob", |r| r.c(a).role == vimp_client::Role::Host(vec![idb]) && r.c(b).role == vimp_client::Role::Follower(ida));
    let clone = |r: &Rig| r.g(b).entities.iter().find(|(_, e)| e.model == COP && !e.ambient).map(|(k, _)| *k);
    rig.until("Bob's copy of the officer holds its pistol", |r| clone(r).is_some_and(|c| r.g(b).entities[&c].weapon == PISTOL));

    // Ann is wanted, Bob is not: no stars for Bob meanwhile; back to 5 when it is over.
    rig.g(a).wanted = Some(2);
    rig.until("Bob's maximum wanted level is 0", |r| r.g(b).max_wanted == Some(0));
    rig.g(a).wanted = Some(0);
    rig.until("Bob's maximum is back", |r| r.g(b).max_wanted == Some(5));
    // Leaving while held at 0 gives it back too.
    let c = rig.add_sharing("Cid", [150.0, 210.0, 30.0]);
    rig.g(c).wanted = Some(0);
    rig.until("Cid follows Ann", |r| r.c(c).role == vimp_client::Role::Follower(ida));
    rig.g(a).wanted = Some(1);
    rig.until("Cid's maximum wanted level is 0", |r| r.g(c).max_wanted == Some(0));
    rig.clients[c].0.disconnect("left");
    assert_eq!(rig.g(c).max_wanted, Some(5), "given back on leaving");
    rig.g(a).wanted = Some(0);
    rig.until("Bob's maximum is back again", |r| r.g(b).max_wanted == Some(5));

    // Bob is wanted: Ann's officer goes after Bob's copy in Ann's game.
    let bob_at_ann = rig.c(a).remote_peds().into_iter().find(|(p, _)| *p == idb).unwrap().1;
    rig.g(b).wanted = Some(3);
    rig.until("the officer is sent after Bob's copy", |r| r.g(a).entities[&cop].combat_target == Some(bob_at_ann));
    assert_eq!(rig.g(a).entities[&cop].combat_tasks, 1, "once, not every pass");
    rig.run_for(400);
    // It fires three rounds at Ann's: three bullets at Bob in Bob's game, each hurting.
    rig.g(a).entities.get_mut(&cop).unwrap().ammo = Some(27);
    rig.until("three bullets at Bob", |r| clone(r).is_some_and(|c| r.g(b).entities[&c].bullets.len() == 3));
    let bob = rig.g(b).player.unwrap();
    let bob_pos = rig.g(b).entities[&bob].pos;
    let c = clone(&rig).unwrap();
    for (to, damage) in rig.g(b).entities[&c].bullets.clone() {
        assert_eq!(damage, vimp_client::police::NPC_BULLET_DAMAGE);
        assert!(dist(to, bob_pos) < 1.0, "at Bob: {to:?}");
    }
    assert!(rig.g(a).entities[&cop].bullets.is_empty(), "Ann's own officer fires for real; nothing replayed there");
}

/// NPC outfits (A115): Ann hosts; her ambient ped was dressed from an outfit asset, which her
/// game reads and sends; Bob's copy is dressed from it, once. Cara, joining later, gets it from
/// the server and dresses her copy too.
#[test]
fn npc_copies_wear_their_originals_outfit() {
    const PED: u64 = 0x1111;
    const OUTFIT: [u32; 3] = [0x38c6_b1c7, 0x44e2_1c90, 0xff07_0404];
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_sharing("Ann", [100.0, 200.0, 30.0]);
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add_sharing("Bob", [150.0, 200.0, 30.0]);
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    let ped = rig.g(a).make_ambient(EntityKind::Ped, PED, [140.0, 200.0, 30.0]);
    rig.g(a).entities.get_mut(&ped).unwrap().outfit = Some(OUTFIT);
    let clone = |r: &Rig, i: usize| {
        let found = r.g(i).entities.iter().find(|(_, e)| e.model == PED && !e.ambient).map(|(k, _)| *k);
        found
    };
    rig.until("Bob's copy is dressed from Ann's ped's outfit", |r| clone(r, b).is_some_and(|c| r.g(b).entities[&c].dressed_from == vec![OUTFIT]));
    rig.run_for(300);
    let copy = clone(&rig, b).unwrap();
    assert_eq!(rig.g(b).entities[&copy].dressed_from.len(), 1, "once");
    assert!(rig.g(a).entities[&ped].dressed_from.is_empty(), "the original is left as it is");
    let c = rig.add_sharing("Cara", [145.0, 205.0, 30.0]);
    rig.until("Cara's copy is dressed too", |r| r.c(c).phase == Phase::Ready && clone(r, c).is_some_and(|x| r.g(c).entities[&x].dressed_from == vec![OUTFIT]));
}

/// The capture key (F9) writes a capture: both players (sent and as shown here) and the nearest entities, in the
/// capture folder; a second press within a second makes none.
#[test]
fn the_capture_key_saves_both_players_and_the_nearest_npcs() {
    const PED: u64 = 0x1111;
    let dir = std::env::temp_dir().join(format!("vimp-capture-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let population = vimp_client::PopulationConfig { enabled: true, ..Default::default() };
    let a = rig.add_with(ClientConfig { name: "Ann".into(), population, capture_dir: Some(dir.clone()), ..Default::default() }, [100.0, 200.0, 30.0]);
    assert!(rig.clients[a].0.capture().is_err(), "not in a session yet: nothing written");
    assert!(!dir.exists());
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add_sharing("Bob", [150.0, 200.0, 30.0]);
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    rig.g(a).make_ambient(EntityKind::Ped, PED, [140.0, 200.0, 30.0]);
    rig.until("Ann has Bob's ped and shares her NPC", |r| !r.c(a).remote_peds().is_empty() && r.g(b).entities.values().any(|e| e.model == PED && !e.ambient));
    rig.run_for(200);
    assert_eq!(rig.clients[a].0.key(0x78, true, false), None, "the key is taken");
    rig.clients[a].0.key(0x78, true, false);
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(files.len(), 1, "one a second: {files:?}");
    let name = files[0].file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with("vimp-capture-") && name.ends_with(".txt"), "{name}");
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(!text.contains("127.0.0.1"), "no addresses");
    assert!(text.contains(&format!("me: player {}, ready,", rig.c(a).me())), "{text}");
    for want in ["\"Ann\" (me)", "\"Bob\"", "here:  live pos (150.", "model 0x1111", "(ours) live", "== nearest entities (1) =="] {
        assert!(text.contains(want), "{want:?} in:\n{text}");
    }
    assert!(rig.g(a).hud.as_deref().is_some_and(|h| h.contains("capture saved")) || rig.g(a).logs.iter().any(|l| l.contains("capture saved")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Shared population is off by default, and takes both: Ann has it on, Bob does not. Ann's game
/// shares nothing (nobody to share with), Bob's keeps its own ambient ped and makes its population.
#[test]
fn population_takes_both_players_to_share() {
    const PED: u64 = 0x1111;
    const BOBS: u64 = 0x4444;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_sharing("Ann", [100.0, 200.0, 30.0]);
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add("Bob", [150.0, 200.0, 30.0], "");
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    rig.g(a).make_ambient(EntityKind::Ped, PED, [155.0, 205.0, 30.0]);
    let bobs = rig.g(b).make_ambient(EntityKind::Ped, BOBS, [152.0, 202.0, 30.0]);
    rig.until("each sees the other", |r| !r.c(a).remote_peds().is_empty() && !r.c(b).remote_peds().is_empty());
    rig.run_for(1500);
    assert_eq!(rig.c(a).role, vimp_client::Role::Solo);
    assert_eq!(rig.c(b).role, vimp_client::Role::Solo);
    assert!(rig.g(b).entities.values().all(|e| e.model != PED), "no copy of Ann's ambient ped");
    assert!(rig.g(b).entities.contains_key(&bobs), "Bob keeps his own");
    assert_eq!(rig.g(b).suppressed, 0, "Bob's game makes its population");
    assert!(rig.c(a).entity_refs().is_empty() && rig.c(b).entity_refs().is_empty(), "nothing networked");
}

/// Population found by listing (Larp's `world_get_all`), not by sampling: both games list their
/// entities, so neither probes; Bob still gets Ann's ped, car and driver, the far ped stays Ann's
/// alone, and Bob's own ambient ped goes.
#[test]
fn population_is_found_by_listing_when_the_game_lists() {
    const PED: u64 = 0x1111;
    const DRIVER: u64 = 0x2222;
    const FAR: u64 = 0x3333;
    const BOBS: u64 = 0x4444;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_sharing("Ann", [100.0, 200.0, 30.0]);
    rig.g(a).lists = true;
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add_sharing("Bob", [150.0, 200.0, 30.0]);
    rig.g(b).lists = true;
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    {
        let mut g = rig.g(a);
        g.make_ambient(EntityKind::Ped, PED, [155.0, 205.0, 30.0]);
        let car = g.make_ambient(EntityKind::Vehicle, CAR, [160.0, 200.0, 30.0]);
        let driver = g.make_ambient(EntityKind::Ped, DRIVER, [160.0, 200.0, 30.0]);
        g.entities.get_mut(&driver).unwrap().vehicle = Some((car, -1));
        g.make_ambient(EntityKind::Ped, FAR, [400.0, 200.0, 30.0]);
    }
    let bobs = rig.g(b).make_ambient(EntityKind::Ped, BOBS, [152.0, 202.0, 30.0]);
    let clone_of = |r: &Rig, model: u64| r.g(b).entities.iter().find(|(_, e)| e.model == model && !e.ambient).map(|(k, _)| *k);
    rig.until("Bob has Ann's ped, car and driver, the driver at the wheel", |r| {
        let (Some(_), Some(c), Some(d)) = (clone_of(r, PED), clone_of(r, CAR), clone_of(r, DRIVER)) else { return false };
        r.g(b).entities[&d].vehicle == Some((c, -1))
    });
    assert!(clone_of(&rig, FAR).is_none(), "beyond the radius: not shared");
    rig.until("Bob's own ambient ped is gone", |r| !r.g(b).entities.contains_key(&bobs));
    assert_eq!((rig.g(a).probes, rig.g(b).probes), (0, 0), "listed, never sampled");
}

/// Vehicles from a slow sender (15 updates a second, as a 15 fps PC): Ann drives a left-hand
/// circle; Bob's copy follows it, its engine runs and its wheels are turned left (the steering
/// its turn rate implies, from the angular velocity Ann's client sends).
#[test]
fn sparse_vehicle_updates_turn_and_steer_the_copy() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_with(ClientConfig { name: "Ann".into(), send_rate: 15, ..Default::default() }, [120.0, 200.0, 30.0]);
    let b = rig.add("Bob", [100.0, 230.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let car = {
        let mut g = rig.g(a);
        let car = g.make(EntityKind::Vehicle, CAR, [120.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        car
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let copy = |r: &Rig| r.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    rig.until("Bob has a copy", |r| copy(r).is_some());
    // A circle of 20 m around (100, 200) at 10 m/s: 0.5 rad/s to the left.
    let (r0, w) = (20.0f32, 0.5f32);
    let t0 = Instant::now();
    let mut end = [0.0f32; 3];
    while t0.elapsed() < Duration::from_millis(1500) {
        let h = t0.elapsed().as_secs_f32() * w;
        let pos = [100.0 + r0 * h.cos(), 200.0 + r0 * h.sin(), 30.0];
        let vel = [-h.sin() * r0 * w, h.cos() * r0 * w, 0.0];
        rig.g(a).walk(pos, h, vel);
        end = pos;
        rig.step();
    }
    let c = copy(&rig).unwrap();
    {
        let g = rig.g(b);
        let e = &g.entities[&c];
        assert!(e.engine, "engine started: {e:?}");
        assert!(e.steer.is_some_and(|s| s > 0.1), "wheels turned left: {:?}", e.steer);
        assert!(e.steers > 10, "steered, not placed: {e:?}");
    }
    rig.until("the copy ends where Ann stopped", |r| dist(r.g(b).entities[&c].pos, end) < 1.5);
}

const SUNNY: u32 = 0x614A_1F91;
const RAIN: u32 = 0x54A6_9840;
const THUNDER: u32 = 0xB677_829F;

/// Time and weather (`sv_worldSync host`): the first player's game is the source; the others
/// show its clock and weather (frozen there), a console change reaches every game including the
/// source's, a late joiner gets the world at once, and leaving gives the game its own back.
#[test]
fn time_and_weather_follow_the_host() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    {
        let mut g = rig.g(a);
        g.clock = Some((21, 30, 0));
        g.weather_state = (RAIN, RAIN, 0.0);
    }
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let ida = rig.c(a).me();
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    rig.until("Ann is the source", |r| r.server.world.borrow().sync.source == ida && r.c(b).sync.source == ida);

    // Bob's game shows Ann's: her clock, her rain, the cycle frozen; and her clock has not moved
    // (the stub's does not run), so his is stopped too.
    rig.until("Bob has Ann's time and weather", |r| {
        let g = r.g(b);
        g.clock.is_some_and(|(h, m, _)| (h, m) == (21, 30)) && g.weather_state.1 == RAIN && g.weather_frozen
    });
    rig.until("Bob's clock stopped as Ann's", |r| r.g(b).clock_paused);
    assert_eq!(rig.g(b).weather_sets.first(), Some(&(RAIN, 0.0)), "the first weather at once");
    assert!(rig.g(a).weather_sets.is_empty() && rig.g(a).clock_sets.is_empty(), "the source's game is left alone");

    // Ann's weather changes in her game: Bob's changes over the transition (15 s by default).
    rig.g(a).weather_state = (SUNNY, SUNNY, 0.0);
    rig.until("Bob's weather goes to sunny over time", |r| r.g(b).weather_sets.last() == Some(&(SUNNY, 15.0)));
    assert!(!rig.g(b).weather_frozen, "the cycle runs during a change over time");

    // The console: thunder at once and 06:15, in every game, Ann's too.
    rig.server.console("world_weather THUNDER 0");
    rig.server.console("world_time 6 15");
    for i in [a, b] {
        rig.until("thunder and 06:15 everywhere", |r| {
            let g = r.g(i);
            g.weather_state == (THUNDER, THUNDER, 0.0) && g.weather_frozen && g.clock.is_some_and(|(h, m, _)| (h, m) == (6, 15))
        });
    }

    // A late joiner gets it at once.
    let c = rig.add("Cat", [120.0, 200.0, 30.0], "");
    rig.until("Cat has the world", |r| {
        let g = r.g(c);
        g.weather_state.1 == THUNDER && g.clock.is_some_and(|(h, m, _)| (h, m) == (6, 15))
    });

    // Bob leaves: his game's own clock and weather again.
    rig.clients[b].0.disconnect("bye");
    {
        let g = rig.g(b);
        assert!(g.world_released >= 1 && !g.weather_frozen && !g.clock_paused, "given back");
    }

    // Ann leaves: the next player's game (Cat's) becomes the source, without a jump.
    let idc = rig.c(c).me();
    let sets = rig.g(c).weather_sets.len();
    rig.clients[a].0.disconnect("bye");
    rig.until("Cat is the source", |r| r.server.world.borrow().sync.source == idc && r.c(c).sync.source == idc);
    rig.run_for(300);
    assert_eq!(rig.g(c).weather_sets.len(), sets, "nothing re-set in the new source's game");
}

/// server.cfg's `sv_weather RAIN` in `host` mode: laid over the source's first report, so the
/// source's game takes the rain and keeps its own clock; the others get both.
#[test]
fn server_cfg_weather_over_the_host() {
    let cfg = ServerConfig { world_weather: RAIN, ..Default::default() };
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), cfg);
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    rig.g(a).clock = Some((21, 30, 0));
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    // Ann's game goes to rain over the transition (15 s by default), from her own weather.
    rig.until("Ann's game turns to rain", |r| r.g(a).weather_sets.last() == Some(&(RAIN, 15.0)));
    assert!(rig.g(a).clock_sets.is_empty(), "Ann's clock is her own");
    rig.until("Bob has rain at 21:30", |r| {
        let g = r.g(b);
        g.weather_state.1 == RAIN && g.clock.is_some_and(|(h, m, _)| (h, m) == (21, 30))
    });
    // Ann's reports (rain coming) keep it rain after the settle time.
    rig.run_for(5000);
    assert_eq!(rig.server.world.borrow().sync.state.map(|s| s.weather), Some(RAIN));
}

/// `sv_worldSync server`: the server's own clock runs (fast here) and its weather is shown; `off`
/// leaves every game alone.
#[test]
fn time_and_weather_from_the_server() {
    let cfg = ServerConfig {
        world_mode: vimp_server::worldsync::WorldMode::Server,
        world_weather: RAIN,
        world_time: Some((8, 0)),
        clock_ms_per_minute: 100,
        ..Default::default()
    };
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), cfg);
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    rig.until("the server's weather and time", |r| {
        let g = r.g(a);
        g.weather_state.1 == RAIN && g.weather_frozen && g.clock.is_some_and(|(h, _, _)| matches!(h, 8 | 9))
    });
    assert_eq!(rig.c(a).sync.source, vimp_proto::SERVER_ID);
    // A game minute each 100 ms: the clock is moved on (when more than a minute off).
    rig.until("the clock runs", |r| r.g(a).clock.is_some_and(|(h, m, _)| h == 8 && m >= 10 || h > 8));
    assert!(!rig.g(a).clock_paused);

    let mut off = Rig::new(
        Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }),
        ServerConfig { world_mode: vimp_server::worldsync::WorldMode::Off, ..Default::default() },
    );
    let b = off.add("Bob", [100.0, 200.0, 30.0], "");
    off.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    off.run_for(500);
    let g = off.g(b);
    assert!(g.weather_sets.is_empty() && g.clock_sets.is_empty() && !g.weather_frozen, "off: nothing touched");
}

/// Appearance: Ann's worn items reach Bob's replica of her (and only when they change), a late
/// joiner's replica of her is dressed at once, and a remade replica is dressed again.
#[test]
fn looks_reach_replicas() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    {
        let mut g = rig.g(a);
        let me = g.player.unwrap();
        g.entities.get_mut(&me).unwrap().look = vec![0x44E2_1C90_0000_0011, 0x0000_0001_0000_0022];
    }
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("Bob's replica of Ann wears her look", |r| {
        r.c(b).remote_peds().first().is_some_and(|(_, p)| r.g(b).entities[p].look == vec![0x44E2_1C90_0000_0011, 0x0000_0001_0000_0022])
    });
    let (_, ped) = rig.c(b).remote_peds()[0];
    rig.run_for(1500);
    assert_eq!(rig.g(b).entities[&ped].looks_applied, 1, "dressed once: nothing changed");

    // Ann takes her hat off: Bob's replica follows; the same items in another order are no change.
    {
        let mut g = rig.g(a);
        let me = g.player.unwrap();
        g.entities.get_mut(&me).unwrap().look = vec![0x0000_0001_0000_0022];
    }
    rig.until("the hat comes off", |r| r.g(b).entities[&ped].look == vec![0x0000_0001_0000_0022]);
    assert_eq!(rig.g(b).entities[&ped].looks_applied, 2);

    // A late joiner gets Ann's look with her.
    let c = rig.add("Cat", [120.0, 200.0, 30.0], "");
    rig.until("Cat's replica of Ann is dressed", |r| {
        let ida = r.c(a).me();
        r.c(c).remote_peds().iter().any(|(id, p)| *id == ida && r.g(c).entities[p].look == vec![0x0000_0001_0000_0022])
    });

    // Bob's replica of Ann is deleted (the game removed it): remade and dressed again.
    rig.g(b).entities.remove(&ped);
    rig.until("a new replica, dressed", |r| {
        r.c(b).remote_peds().first().is_some_and(|(_, p)| *p != ped && r.g(b).entities.get(p).is_some_and(|e| e.look == vec![0x0000_0001_0000_0022]))
    });

    // Bob turns appearance off: his replicas stay in the model's own look.
    let d = rig.add_with(
        ClientConfig { name: "Dan".into(), appearance: vimp_client::AppearanceConfig { enabled: false, interval_ms: 1000 }, ..Default::default() },
        [130.0, 200.0, 30.0],
    );
    rig.until("Dan sees Ann", |r| !r.c(d).remote_peds().is_empty());
    rig.run_for(500);
    assert!(rig.c(d).remote_peds().iter().all(|(_, p)| rig.g(d).entities.get(p).is_none_or(|e| e.looks_applied == 0)));
}

/// Detailed vehicle sync (RageCoop's design): a VI Menu spawn's lock, damage, health and
/// switches show on Bob's copy; nothing is re-applied while nothing changes; a change is applied
/// once; a player who joins later sees the car as it is now, from the server's copy of its detail.
/// GTA VI cars' whole fitted lists (160 items each, every detail carrying them) reach another
/// player's copies and a late joiner's, several cars at once: the detail still fits a packet.
#[test]
fn fitted_item_lists_reach_every_copy() {
    use vimp_proto::{VehicleDetail, detail};
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    let mut cars = Vec::new();
    for i in 0..5u32 {
        let car = rig.g(a).make(EntityKind::Vehicle, CAR, [100.0 + 4.0 * i as f32, 205.0, 30.0], 0.0);
        let mut fitted: Vec<u32> = (0..160u32).map(|k| (k + 1000 * i).wrapping_mul(0x9E37_79B9) | 0x8000_0000).collect();
        fitted.sort_unstable();
        let d = VehicleDetail { has: detail::FITTED | detail::LOCK | detail::BODY_HEALTH, fitted, lock: 1, body_health: 0.9, ..Default::default() };
        rig.g(a).entities.get_mut(&car).unwrap().detail = Some(d.clone());
        cars.push((car, d));
    }
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    for (car, _) in &cars {
        assert!(rig.clients[a].0.network_entity(*car, EntityKind::Vehicle));
    }
    let shows_all = |r: &Rig, i: usize| {
        cars.iter().all(|(car, d)| {
            let Some(net) = r.c(a).entity_refs().into_iter().find(|(_, _, g)| *g == Some(*car)).map(|e| e.0) else { return false };
            r.c(i).entity_refs().into_iter().find(|(id, _, _)| *id == net).and_then(|e| e.2).is_some_and(|c| r.g(i).entities.get(&c).is_some_and(|e| e.detail.as_ref() == Some(d)))
        })
    };
    rig.until("Bob's copies have every car's list", |r| shows_all(r, b));
    let c = rig.add("Cat", [104.0, 210.0, 30.0], "");
    rig.until("Cat's copies too", |r| r.c(c).phase == Phase::Ready && shows_all(r, c));
}

#[test]
fn vehicle_details_reach_replicas_and_late_joiners() {
    use vimp_client::VehicleOp;
    use vimp_proto::{VehicleDetail, detail, vehicle_flags};
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    let car = rig.g(a).make(EntityKind::Vehicle, CAR, [104.0, 200.0, 30.0], 1.5);
    let state = VehicleDetail {
        has: detail::LOCK | detail::DAMAGE | detail::BODY_HEALTH | detail::ENGINE_HEALTH,
        lock: 2,
        windows_broken: 0b10,
        doors_open: 0b1,
        doors_broken: 0b1_0000,
        tyres_burst: 0b10_0000,
        body_health: 0.8,
        engine_health: 0.4,
        ..Default::default()
    };
    {
        let mut g = rig.g(a);
        let e = g.entities.get_mut(&car).unwrap();
        e.detail = Some(state.clone());
        // Ann's game reads the engine (off) and the lights (on).
        e.switches = (vehicle_flags::LIGHTS, vehicle_flags::LIGHTS | vehicle_flags::ENGINE);
    }
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    assert!(rig.clients[a].0.network_entity(car, EntityKind::Vehicle));
    let copy_of = |r: &Rig, i: usize| -> Option<vimp_client::GameRef> {
        let net = r.c(a).entity_refs().into_iter().find(|(_, _, g)| *g == Some(car))?.0;
        r.c(i).entity_refs().into_iter().find(|(id, _, _)| *id == net)?.2
    };
    let shows = |r: &Rig, i: usize, d: &VehicleDetail| copy_of(r, i).is_some_and(|c| r.g(i).entities.get(&c).is_some_and(|e| e.detail.as_ref() == Some(d)));
    rig.until("Bob's copy shows the car as it is", |r| shows(r, b, &state));
    let cb = copy_of(&rig, b).unwrap();
    assert_eq!(rig.g(b).entities[&cb].switches, (vehicle_flags::LIGHTS, vehicle_flags::LIGHTS | vehicle_flags::ENGINE), "lights on, engine off");
    assert!(!rig.g(b).entities[&cb].engine, "the engine is known off: not started by guess");
    let ops = rig.g(b).entities[&cb].vehicle_ops.clone();
    assert!(ops.contains(&VehicleOp::BreakWindow(1)) && ops.contains(&VehicleOp::BurstTyre(5)) && ops.contains(&VehicleOp::BreakDoor(4)) && ops.contains(&VehicleOp::OpenDoor(0)), "{ops:?}");

    // Details keep coming twice a second; nothing changed, so nothing is applied again.
    rig.run_for(1500);
    assert_eq!(rig.g(b).entities[&cb].vehicle_ops.len(), ops.len(), "{:?}", rig.g(b).entities[&cb].vehicle_ops);

    // Ann unlocks it and turns the engine on: one change each.
    let mut now = state.clone();
    now.lock = 1;
    {
        let mut g = rig.g(a);
        let e = g.entities.get_mut(&car).unwrap();
        e.detail = Some(now.clone());
        e.switches.0 |= vehicle_flags::ENGINE;
    }
    rig.until("Bob's copy is unlocked", |r| shows(r, b, &now));
    rig.run_for(300);
    let after = rig.g(b).entities[&cb].vehicle_ops[ops.len()..].to_vec();
    assert_eq!(after.iter().filter(|o| matches!(o, VehicleOp::Lock(1))).count(), 1, "{after:?}");
    assert_eq!(after.iter().filter(|o| matches!(o, VehicleOp::Switch { flag: vehicle_flags::ENGINE, on: true })).count(), 1, "{after:?}");
    assert_eq!(after.len(), 2, "{after:?}");

    // Ann's game stops reading it: Cat, joining now, still sees it as it was last sent.
    rig.g(a).entities.get_mut(&car).unwrap().detail = None;
    rig.run_for(300);
    let c = rig.add("Cat", [104.0, 210.0, 30.0], "");
    rig.until("Cat's copy shows the car as it is", |r| r.c(c).phase == Phase::Ready && shows(r, c, &now));
}

/// GTA VI paint and livery (recipes in look categories, read with plain natives on the owner's
/// side): Ann's red and white car with a livery shows so on Bob's copy and on a late joiner's; a
/// repaint is one change, a livery taken off is taken off, nothing is made again while nothing
/// changes.
#[test]
fn car_paint_and_livery_reach_every_copy() {
    use vimp_client::VehicleOp;
    use vimp_proto::{VehicleDetail, detail};
    // The look categories the asi reads (joaat of PAINT1_COLOUR, PAINT2_COLOUR, LIVERY) and recipes.
    const PAINT1: u32 = 0xFDB5_08CB;
    const PAINT2: u32 = 0x9685_3611;
    const LIVERY: u32 = 0x805D_8F10;
    const RED: u32 = 0x1111_0001;
    const BLUE: u32 = 0x1111_0002;
    const WHITE: u32 = 0x2222_0001;
    const STRIPES: u32 = 0x3333_0001;
    let looks = |l: &[(u32, u32)]| {
        let mut l = l.to_vec();
        l.sort_by_key(|x| x.0);
        VehicleDetail { has: detail::LOOKS, looks: l, ..Default::default() }
    };
    let mut rig = Rig::new(Box::new(OneResource { data: b"print('hi')".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    let car = rig.g(a).make(EntityKind::Vehicle, CAR, [104.0, 200.0, 30.0], 1.5);
    let painted = looks(&[(PAINT1, RED), (PAINT2, WHITE), (LIVERY, STRIPES)]);
    rig.g(a).entities.get_mut(&car).unwrap().detail = Some(painted.clone());
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    assert!(rig.clients[a].0.network_entity(car, EntityKind::Vehicle));
    let copy_of = |r: &Rig, i: usize| -> Option<vimp_client::GameRef> {
        let net = r.c(a).entity_refs().into_iter().find(|(_, _, g)| *g == Some(car))?.0;
        r.c(i).entity_refs().into_iter().find(|(id, _, _)| *id == net)?.2
    };
    let shows = |r: &Rig, i: usize, d: &VehicleDetail| copy_of(r, i).is_some_and(|c| r.g(i).entities.get(&c).is_some_and(|e| e.detail.as_ref() == Some(d)));
    rig.until("Bob's copy is red and white with stripes", |r| shows(r, b, &painted));
    let cb = copy_of(&rig, b).unwrap();
    let ops = rig.g(b).entities[&cb].vehicle_ops.clone();
    assert_eq!(ops.iter().filter(|o| matches!(o, VehicleOp::Look { .. })).count(), 3, "{ops:?}");

    rig.run_for(1500);
    assert_eq!(rig.g(b).entities[&cb].vehicle_ops.len(), ops.len(), "nothing made again: {:?}", rig.g(b).entities[&cb].vehicle_ops);

    // Ann repaints it blue and takes the stripes off.
    let repainted = looks(&[(PAINT1, BLUE), (PAINT2, WHITE), (LIVERY, 0)]);
    rig.g(a).entities.get_mut(&car).unwrap().detail = Some(repainted.clone());
    rig.until("Bob's copy is blue, no stripes", |r| shows(r, b, &repainted));
    rig.run_for(1500);
    let after = rig.g(b).entities[&cb].vehicle_ops[ops.len()..].to_vec();
    assert_eq!(after, vec![VehicleOp::Look { category: LIVERY, recipe: 0 }, VehicleOp::Look { category: PAINT1, recipe: BLUE }], "{after:?}");

    let c = rig.add("Cat", [104.0, 210.0, 30.0], "");
    rig.until("Cat's copy is blue too", |r| r.c(c).phase == Phase::Ready && shows(r, c, &repainted));
}

/// The bug as players saw it: Bob's game has its own parked car of the model where Ann got into
/// hers and uses it for hers; Bob's is blue, Ann's red. It is repainted to Ann's colours.
#[test]
fn a_car_both_games_have_gets_the_owners_paint() {
    use vimp_proto::{VehicleDetail, detail};
    const PAINT1: u32 = 0xFDB5_08CB;
    const PAINT2: u32 = 0x9685_3611;
    let looks = |p1: u32, p2: u32| VehicleDetail { has: detail::LOOKS, looks: vec![(PAINT2, p2), (PAINT1, p1)], ..Default::default() };
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    rig.until("Ann's ped at Bob's", |r| !r.c(b).remote_peds().is_empty());
    let spot = [105.0, 205.0, 30.0];
    let twin = rig.g(b).make_ambient(EntityKind::Vehicle, CAR, [106.0, 206.0, 30.0]);
    rig.g(b).entities.get_mut(&twin).unwrap().detail = Some(looks(0x1111_0002, 0x2222_0002));
    let red = looks(0x1111_0001, 0x2222_0001);
    let car = {
        let mut g = rig.g(a);
        let c = g.make(EntityKind::Vehicle, CAR, spot, 0.0);
        g.entities.get_mut(&c).unwrap().detail = Some(red.clone());
        g.local_vehicle = Some(c);
        g.walk(spot, 0.0, [0.0; 3]);
        c
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    rig.until("Bob's own car stands for Ann's", |r| r.c(b).entity_refs().iter().any(|(id, _, g)| *id == net && *g == Some(twin)));
    let mut want = red.clone();
    want.looks.sort_by_key(|l| l.0);
    rig.until("Bob's car has Ann's paint", |r| r.g(b).entities[&twin].detail.as_ref().is_some_and(|d| d.looks == want.looks));
}

/// A client of another protocol (an old vimp.asi saying 8) gets the clear refusal, never a
/// half-joined session: Hello's layout is the same in every protocol, so the server reads it and
/// answers with a Reject that names both protocols.
#[test]
fn old_protocol_is_refused_clearly() {
    use vimp_net::{Channel, Event};
    use vimp_proto::{ClientMsg, PROTOCOL_VERSION, ServerMsg};
    assert_eq!(PROTOCOL_VERSION, 15);
    let mut rig = Rig::new(Box::new(OneResource { data: Vec::new(), lie: false }), ServerConfig::default());
    let mut old = vimp_net::Host::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let conn = old.connect(rig.server.local_addr(), Instant::now());
    let hello = ClientMsg::Hello { proto: 8, name: "Old".into(), build: "b99f876b74d4a77f".into(), password: String::new() };
    let mut said = false;
    let mut answers = Vec::new();
    let t = Instant::now();
    while answers.is_empty() && t.elapsed() < Duration::from_secs(5) {
        rig.step();
        let now = Instant::now();
        old.update(now);
        while let Some(e) = old.poll() {
            match e {
                Event::Connected(..) if !said => {
                    old.send(conn, Channel::Reliable, &hello.encode());
                    said = true;
                }
                Event::Message(_, _, data) => answers.push(ServerMsg::decode(&data)),
                _ => {}
            }
        }
        old.flush(now);
    }
    assert!(said, "connected");
    match answers.first() {
        Some(Ok(ServerMsg::Reject { reason })) => assert!(reason.contains("protocol 8") && reason.contains("(15)"), "{reason}"),
        other => panic!("expected a Reject, got {other:?}"),
    }
    assert!(rig.server.take_log().iter().all(|l| !l.contains("joined: Old")));
}

fn _shared_is_rc(_: &Shared) {}

/// A remote player getting into a car near their ped: the ped is tasked in (not put in its seat)
/// and counts as seated once the game has it inside; getting out is tasked too and it walks on
/// from where it got out, not teleported.
#[test]
fn remote_players_get_in_and_out_by_task() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.g(b).board_tasks = true;
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    rig.until("Ann's ped at Bob's", |r| !r.c(b).remote_peds().is_empty());
    let (_, ped) = rig.c(b).remote_peds()[0];
    rig.run_for(30);
    let car = {
        let mut g = rig.g(a);
        let car = g.make(EntityKind::Vehicle, CAR, [103.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        car
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    rig.until("Bob's copy of Ann is tasked in", |r| !r.g(b).boardings.is_empty());
    let (who, into) = rig.g(b).boardings[0];
    let (copy, seat) = into.expect("getting in");
    assert_eq!((who, seat), (ped, -1));
    rig.run_for(30);
    assert_eq!(rig.g(b).entities[&ped].vehicle, None, "not put in its seat while the task runs");
    // The game has it inside: seated, and not seated again.
    rig.g(b).entities.get_mut(&ped).unwrap().vehicle = Some((copy, -1));
    rig.run_for(60);
    assert_eq!(rig.g(b).boardings.len(), 1);
    // Ann gets out where she got in.
    rig.g(a).local_vehicle = None;
    rig.until("Bob's copy of Ann is tasked out", |r| r.g(b).boardings.len() == 2);
    assert_eq!(rig.g(b).boardings[1], (ped, None));
    let snaps = rig.g(b).entities[&ped].snaps;
    {
        let mut g = rig.g(b);
        let e = g.entities.get_mut(&ped).unwrap();
        e.vehicle = None;
        e.pos = [101.0, 200.0, 30.0];
    }
    rig.run_for(60);
    assert_eq!(rig.g(b).entities[&ped].snaps, snaps, "walks on from where it got out");
}

/// Ann drives; Bob, on foot beside her car, asks to get in (`/board`, the co-op menu's "Get in a
/// friend's car"): his game puts him in the first free passenger seat of his copy of her car, and
/// Ann's game shows Bob's copy in that seat of her car (the car stays hers).
#[test]
fn a_friend_gets_in_as_a_passenger() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [106.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let idb = rig.c(b).me();
    rig.until("each has the other's ped", |r| !r.c(a).remote_peds().is_empty() && !r.c(b).remote_peds().is_empty());
    let car = {
        let mut g = rig.g(a);
        let car = g.make(EntityKind::Vehicle, CAR, [103.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        car
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let (_, ann) = rig.c(b).remote_peds()[0];
    rig.until("Bob's copy of Ann sits at the wheel", |r| {
        let copy = r.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
        copy.is_some() && r.g(b).entities[&ann].vehicle == Some((copy.unwrap(), -1))
    });
    let copy = rig.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2).unwrap();
    rig.clients[b].0.chat("/board");
    let bob = rig.g(b).player.unwrap();
    assert_eq!(rig.g(b).entities[&bob].vehicle, Some((copy, 0)), "put in the first passenger seat");
    {
        let mut g = rig.g(b);
        g.local_vehicle = Some(copy);
        g.local_seat = Some(0);
    }
    rig.until("Ann sees Bob in her passenger seat", |r| {
        let peds = r.c(a).remote_peds();
        let Some((_, bp)) = peds.iter().find(|(id, _)| *id == idb).copied() else { return false };
        r.g(a).entities[&bp].vehicle == Some((car, 0))
    });
    assert!(rig.c(a).entity_refs().iter().any(|(id, o, _)| *id == net && *o == rig.c(a).me()), "still Ann's car");
}

/// Three players, two of them in one car (ReVIved-MP's A125: a car per rider showed up in a
/// three-PC session): Bob rides in Ann's car; Cid's game shows one car with both in it, and no
/// game makes a second car for Bob, also after a while of driving.
#[test]
fn two_riders_in_one_car_are_one_car_for_a_third() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [106.0, 200.0, 30.0], "");
    let c = rig.add("Cid", [112.0, 200.0, 30.0], "");
    rig.until("all joined", |r| [a, b, c].iter().all(|i| r.c(*i).phase == Phase::Ready));
    let (ida, idb) = (rig.c(a).me(), rig.c(b).me());
    rig.until("everyone has the others' peds", |r| [a, b, c].iter().all(|i| r.c(*i).remote_peds().len() == 2));
    let car = {
        let mut g = rig.g(a);
        let car = g.make(EntityKind::Vehicle, CAR, [103.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        car
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let copy_at = |r: &Rig, i: usize| r.c(i).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    rig.until("Bob's game has the car", |r| copy_at(r, b).is_some());
    let copy = copy_at(&rig, b).unwrap();
    {
        let mut g = rig.g(b);
        g.local_vehicle = Some(copy);
        g.local_seat = Some(0);
    }
    let seat_of = |r: &Rig, i: usize, who: u16| {
        let peds = r.c(i).remote_peds();
        let p = peds.iter().find(|(id, _)| *id == who)?.1;
        r.g(i).entities[&p].vehicle
    };
    rig.until("Cid sees Ann driving and Bob beside her in one car", |r| {
        let Some(cc) = copy_at(r, c) else { return false };
        seat_of(r, c, ida) == Some((cc, -1)) && seat_of(r, c, idb) == Some((cc, 0))
    });
    for i in 0..40 {
        let p = [103.0 + i as f32 * 0.5, 200.0, 30.0];
        rig.g(a).walk(p, 0.0, [10.0, 0.0, 0.0]);
        rig.g(b).local.pos = p;
        rig.run_for(10);
    }
    rig.run_for(300);
    for i in [a, b, c] {
        assert_eq!(rig.c(i).entity_refs().len(), 1, "one networked car in game {i}: {:?}", rig.c(i).entity_refs());
        assert_eq!(rig.g(i).of_kind(EntityKind::Vehicle).len(), 1, "one car in game {i}");
    }
}

/// `stance_sync = 1` on both: Ann falls (ragdoll) and her copy at Bob's goes down and is not
/// walked meanwhile; she gets up and it gets up where she is. She crouches and it crouches.
/// With it off (the default) her falls are not sent.
#[test]
fn falls_and_crouch_follow_with_stance_sync() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let motion = vimp_client::motion::MotionConfig { stance: true, ..Default::default() };
    let a = rig.add_with(ClientConfig { name: "Ann".into(), motion, ..Default::default() }, [100.0, 200.0, 30.0]);
    let b = rig.add_with(ClientConfig { name: "Bob".into(), motion, ..Default::default() }, [110.0, 200.0, 30.0]);
    let c = rig.add("Cy", [120.0, 200.0, 30.0], "");
    rig.until("all joined", |r| (0..3).all(|i| r.c(i).phase == Phase::Ready));
    let ida = rig.c(a).me();
    let copy_of_ann = |r: &Rig, i: usize| r.c(i).remote_peds().iter().find(|(id, _)| *id == ida).map(|p| p.1);
    rig.until("Ann's copies", |r| copy_of_ann(r, b).is_some() && copy_of_ann(r, c).is_some());
    let (pb, pc) = (copy_of_ann(&rig, b).unwrap(), copy_of_ann(&rig, c).unwrap());
    rig.g(a).local.flags |= vimp_proto::flags::RAGDOLL;
    rig.until("Ann's copy at Bob's is down", |r| r.g(b).entities[&pb].down);
    let tasks = rig.g(b).entities[&pb].tasks;
    for i in 0..20 {
        rig.g(a).walk([100.0 + i as f32 * 0.3, 200.0, 30.0], 0.0, [0.0; 3]);
        rig.run_for(10);
    }
    assert_eq!(rig.g(b).entities[&pb].tasks, tasks, "not walked while down");
    rig.g(a).local.flags &= !vimp_proto::flags::RAGDOLL;
    rig.until("up again, where Ann got up", |r| !r.g(b).entities[&pb].down && dist(r.g(b).entities[&pb].pos, [105.7, 200.0, 30.0]) < 0.6);
    assert_eq!(rig.g(b).entities[&pb].downs, 1);
    rig.g(a).local.flags |= vimp_proto::flags::CROUCHING;
    rig.until("crouched", |r| r.g(b).entities[&pb].crouched);
    rig.g(a).local.flags &= !vimp_proto::flags::CROUCHING;
    rig.until("standing", |r| !r.g(b).entities[&pb].crouched);
    assert_eq!(rig.g(c).entities[&pc].downs, 0, "Cy has stance_sync off: his copy never goes down");
}

fn coop_rig(a_cfg: vimp_client::CoopConfig, b_cfg: vimp_client::CoopConfig) -> (Rig, usize, usize) {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_with(ClientConfig { name: "Ann".into(), coop: a_cfg, ..Default::default() }, [100.0, 200.0, 30.0]);
    let b = rig.add_with(ClientConfig { name: "Bob".into(), coop: b_cfg, ..Default::default() }, [100.0, 300.0, 30.0]);
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    rig.until("each has the other's ped", |r| !r.c(a).remote_peds().is_empty() && !r.c(b).remote_peds().is_empty());
    (rig, a, b)
}

fn hud_has(rig: &Rig, i: usize, text: &str) -> bool {
    rig.g(i).hud.as_deref().is_some_and(|h| h.contains(text))
}

/// Wanted levels are sent and shown in the compass; with `shared_wanted`, when the other player
/// loses the police so do you. Friend blips follow the other player's copy.
#[test]
fn coop_wanted_compass_and_blips() {
    let on = vimp_client::CoopConfig { shared_wanted: true, friend_blips: true, ..Default::default() };
    let (mut rig, a, b) = coop_rig(on, vimp_client::CoopConfig::default());
    rig.until("Ann's compass shows Bob 100 m north", |r| hud_has(r, a, "Bob  100 m N"));
    let (_, bob) = rig.c(a).remote_peds()[0];
    rig.until("a blip on Bob's copy", |r| r.g(a).blips.iter().any(|x| x.1 == Some(bob)));
    assert!(rig.g(b).blips.is_empty(), "friend_blips is off for Bob");
    rig.g(a).wanted = Some(2);
    rig.g(b).wanted = Some(0);
    rig.run_for(100);
    rig.g(b).wanted = Some(3);
    rig.until("Ann sees Bob's three stars", |r| hud_has(r, a, "Bob  100 m N  ***"));
    assert!(hud_has(&rig, a, "Bob is wanted (3 stars)"));
    rig.g(b).wanted = Some(0);
    rig.until("Ann's wanted level cleared with Bob's", |r| r.g(a).wanted_clears == 1);
    assert_eq!(rig.g(b).wanted_clears, 0);
    rig.clients[b].0.disconnect("bye");
    rig.until("the blip goes with Bob", |r| r.g(a).blips.is_empty());
}

/// Quick chat, teleporting to a friend, and a summon that takes the friend's consent.
#[test]
fn coop_quick_chat_teleport_and_summon() {
    let d = vimp_client::CoopConfig::default();
    let (mut rig, a, b) = coop_rig(d, d);
    rig.clients[b].0.chat("/q 1");
    rig.until("Ann sees Bob's quick chat", |r| hud_has(r, a, "Bob:") && hud_has(r, a, "Follow me"));
    rig.clients[a].0.chat("/tp bob");
    let to = rig.g(a).teleports.last().unwrap().0;
    assert!(dist(to, [102.0, 300.0, 30.0]) < 0.1, "beside Bob: {to:?}");
    rig.g(a).walk(to, 0.0, [0.0; 3]);
    rig.g(b).walk([500.0, 500.0, 30.0], 0.0, [0.0; 3]);
    rig.run_for(100);
    rig.clients[a].0.chat("/summon");
    rig.until("Bob is asked", |r| hud_has(r, b, "wants to bring you"));
    assert!(rig.g(b).teleports.is_empty(), "nothing happens without consent");
    // Ann's place is 450 m off and not loaded in Bob's game yet: he is held there until it is.
    rig.g(b).ground_missing = true;
    rig.clients[b].0.chat("/accept");
    let to = rig.g(b).teleports.last().unwrap().0;
    assert!(dist(to, [104.0, 300.0, 30.0]) < 0.1, "beside Ann: {to:?}");
    rig.run_for(300);
    assert!(rig.g(b).held, "held while the ground loads");
    rig.g(b).ground_missing = false;
    rig.until("let go once the ground is there", |r| !r.g(b).held);
    rig.until("Ann hears Bob accepted", |r| hud_has(r, a, "Bob accepted"));
    rig.clients[b].0.chat("/accept");
    assert_eq!(rig.g(b).teleports.len(), 1, "a summon is used once");
    // Held for the ground and the session ends: let go, never left frozen in story mode.
    rig.g(a).walk([900.0, 900.0, 30.0], 0.0, [0.0; 3]);
    rig.run_for(300);
    rig.g(b).ground_missing = true;
    rig.clients[b].0.chat("/tp ann");
    rig.run_for(100);
    assert!(rig.g(b).held, "held after a long /tp");
    rig.clients[b].0.disconnect("bye");
    assert!(!rig.g(b).held, "let go on leaving");
}

/// `share_props`: a prop Ann has (a trainer's spawn) is found among the game's objects and
/// shown in Bob's game; the map's own objects and far ones are not.
#[test]
fn coop_props_are_shared() {
    let on = vimp_client::CoopConfig { share_props: true, ..Default::default() };
    let (mut rig, a, b) = coop_rig(on, vimp_client::CoopConfig::default());
    let (prop, far) = {
        let mut g = rig.g(a);
        g.lists = true;
        let prop = g.make(EntityKind::Object, 0x5151, [105.0, 200.0, 30.0], 0.0);
        let far = g.make(EntityKind::Object, 0x5252, [900.0, 200.0, 30.0], 0.0);
        g.make(EntityKind::Object, 0x5353, [104.0, 200.0, 30.0], 0.0);
        g.own_props.insert(prop);
        g.own_props.insert(far);
        (prop, far)
    };
    rig.until("Bob has Ann's prop", |r| r.g(b).of_kind(EntityKind::Object).iter().any(|(_, e)| e.model == 0x5151));
    rig.run_for(200);
    let models: Vec<u64> = rig.g(b).of_kind(EntityKind::Object).iter().map(|(_, e)| e.model).collect();
    assert_eq!(models, vec![0x5151], "only Ann's near prop");
    assert!(rig.c(a).entity_refs().iter().any(|(_, o, g)| *g == Some(prop) && *o == rig.c(a).me()), "owned by Ann");
    assert!(!rig.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(far)));
}

/// Story co-op: Ann's mission and objective reach Bob (the objective as a map blip), and a
/// cutscene is skipped in each game once more than half the players voted.
#[test]
fn coop_story_status_and_skip_vote() {
    let on = vimp_client::CoopConfig { story: true, ..Default::default() };
    let (mut rig, a, b) = coop_rig(on, on);
    rig.g(a).mission = Some((0xABC, 2, Some([300.0, 0.0, 30.0])));
    rig.until("Bob sees Ann's mission", |r| hud_has(r, b, "Ann: mission 00000abc, stage 2"));
    rig.until("and her objective on his map", |r| r.g(b).blips.iter().any(|x| x.2 == Some([300.0, 0.0, 30.0])));
    rig.g(a).mission = Some((0xABC, 3, None));
    rig.until("the objective blip goes", |r| r.g(b).blips.is_empty());
    rig.g(a).cutscene = Some(7);
    rig.g(b).cutscene = Some(7);
    rig.run_for(100);
    rig.clients[a].0.chat("/skip");
    rig.run_for(300);
    assert_eq!((rig.g(a).skips, rig.g(b).skips), (0, 0), "one of two is not more than half");
    rig.clients[b].0.chat("/skip");
    rig.until("both skip", |r| r.g(a).skips == 1 && r.g(b).skips == 1);
}

/// Loadout sync: the weapons Ann carries reach Bob's copy of her, none put in its hand; a new
/// one is given once; a late joiner gets them with her; `share_loadout = 0` gives nothing. Ann
/// putting her pistol away puts the copy's away too.
#[test]
fn loadouts_reach_copies_and_weapons_are_put_away() {
    const PISTOL: u32 = 0x5875_B5DC;
    const KNIFE: u32 = 0x6B99_2EEE;
    const ROD: u32 = 0xCCCA_787D;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    {
        let mut g = rig.g(a);
        let me = g.player.unwrap();
        g.entities.get_mut(&me).unwrap().carried = vec![KNIFE, PISTOL];
    }
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let ida = rig.c(a).me();
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    let copy_of_ann = |r: &Rig, i: usize| r.c(i).remote_peds().into_iter().find(|(id, _)| *id == ida).map(|p| p.1);
    let carries = |r: &Rig, i: usize, want: &[u32]| {
        copy_of_ann(r, i).is_some_and(|p| {
            let g = r.g(i);
            let mut have = g.entities.get(&p).map(|e| e.carried.clone()).unwrap_or_default();
            have.sort_unstable();
            let mut want = want.to_vec();
            want.sort_unstable();
            have == want
        })
    };
    rig.until("Bob's copy of Ann carries her weapons", |r| carries(r, b, &[KNIFE, PISTOL]));
    let ped = copy_of_ann(&rig, b).unwrap();
    assert_eq!(rig.g(b).entities[&ped].weapon, 0, "none put in its hand");

    // Ann draws her pistol, then puts it away: the copy follows both ways.
    rig.g(a).local.weapon = PISTOL;
    rig.until("the copy holds the pistol", |r| r.g(b).entities[&ped].weapon == PISTOL);
    rig.g(a).local.weapon = 0;
    rig.until("the copy puts it away", |r| r.g(b).entities[&ped].weapon == 0);

    // Ann picks up a fishing rod: only it is given.
    {
        let mut g = rig.g(a);
        let me = g.player.unwrap();
        g.entities.get_mut(&me).unwrap().carried.push(ROD);
    }
    rig.until("the copy carries the rod too", |r| carries(r, b, &[KNIFE, PISTOL, ROD]));
    assert_eq!(rig.g(b).entities[&ped].carried.len(), 3, "nothing given twice");

    // A late joiner gets Ann's loadout with her.
    let c = rig.add("Cat", [120.0, 200.0, 30.0], "");
    rig.until("Cat's copy of Ann carries her weapons", |r| carries(r, c, &[KNIFE, PISTOL, ROD]));

    // Dan has share_loadout = 0: his copy of Ann carries nothing.
    let loadout = vimp_client::LoadoutConfig { enabled: false, ..Default::default() };
    let d = rig.add_with(ClientConfig { name: "Dan".into(), loadout, ..Default::default() }, [130.0, 200.0, 30.0]);
    rig.until("Dan sees Ann", |r| copy_of_ann(r, d).is_some());
    rig.run_for(500);
    assert!(carries(&rig, d, &[]));
}

/// The point key (B): held on foot, Ann points and Bob's copy of her too; let go, both stop.
/// Not while chat is open (a typed B), another plugin's menu is open or she is in a vehicle.
#[test]
fn pointing_shows_on_copies() {
    const B: u32 = 0x42;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| r.c(a).phase == Phase::Ready && r.c(b).phase == Phase::Ready);
    let ida = rig.c(a).me();
    rig.until("Bob has Ann's copy", |r| r.c(b).remote_peds().iter().any(|(id, _)| *id == ida));
    let ped = rig.c(b).remote_peds().into_iter().find(|(id, _)| *id == ida).unwrap().1;
    let me = rig.g(a).player.unwrap();
    let ann_points = |r: &Rig| r.g(a).entities[&me].pointing.is_some();
    let copy_points = |r: &Rig| r.g(b).entities[&ped].pointing.is_some();

    // Ann's camera looks north-east: she and her copy point there (not where Bob's camera looks).
    rig.g(a).camera_target = Some([800.0, 900.0, 40.0]);
    rig.g(b).camera_target = Some([-500.0, 0.0, 0.0]);
    rig.clients[a].0.key(B, true, false);
    rig.until("Ann and her copy point where she looks", |r| {
        r.g(a).entities[&me].pointing == Some([800.0, 900.0, 40.0]) && r.g(b).entities[&ped].pointing == Some([800.0, 900.0, 40.0])
    });
    rig.g(a).camera_target = Some([-800.0, 900.0, 40.0]);
    rig.until("the arms follow her camera", |r| r.g(b).entities[&ped].pointing == Some([-800.0, 900.0, 40.0]));
    rig.clients[a].0.key(B, false, false);
    rig.until("both stop", |r| !ann_points(r) && !copy_points(r));

    // Chat open: B is a letter.
    rig.clients[a].0.key(0x54, true, false);
    assert!(rig.c(a).ui.chat_open());
    rig.clients[a].0.key(B, true, false);
    rig.run_for(300);
    assert!(!ann_points(&rig) && !copy_points(&rig), "typing a b does not point");
    rig.clients[a].0.key(B, false, false);
    rig.clients[a].0.key(0x1B, true, false);
    assert!(!rig.c(a).ui.chat_open());

    // Another plugin's menu open: nothing; closed while B is still held: she points.
    rig.g(a).other_menu = true;
    rig.clients[a].0.key(B, true, false);
    rig.run_for(300);
    assert!(!ann_points(&rig), "not under another menu");
    rig.g(a).other_menu = false;
    rig.until("points once the menu is closed", |r| ann_points(r) && copy_points(r));
    rig.clients[a].0.key(B, false, false);
    rig.until("both stop", |r| !ann_points(r) && !copy_points(r));

    // In a vehicle: nothing.
    let car = rig.g(a).make(EntityKind::Vehicle, CAR, [100.0, 202.0, 30.0], 0.0);
    rig.g(a).local_vehicle = Some(car);
    rig.clients[a].0.key(B, true, false);
    rig.run_for(300);
    assert!(!ann_points(&rig) && !copy_points(&rig), "not in a vehicle");
    let points = rig.g(a).entities[&me].points;
    assert_eq!(points, 2, "told to point twice in all");
}

/// Soak (after ReVIved-MP's B106 bot soak): eight players walking, driving and shooting for
/// `VIMP_SOAK_S` seconds (30 by default); every few seconds one vanishes without a goodbye and
/// joins again. At the end everyone is in, sees everyone else once, and the server is still
/// answering. Slow, so not part of the normal run: `cargo test -p vimp-client --test loopback
/// soak -- --ignored`.
#[test]
#[ignore]
fn soak_eight_players_coming_and_going() {
    use vimp_proto::flags;
    let secs: u64 = std::env::var("VIMP_SOAK_S").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let names: Vec<String> = (0..8).map(|i| format!("Bot{i}")).collect();
    for (i, n) in names.iter().enumerate() {
        rig.add(n, [100.0 + i as f32 * 5.0, 200.0, 30.0], "");
    }
    rig.until("all in", |r| r.clients.iter().all(|c| c.0.phase == Phase::Ready));
    let t0 = Instant::now();
    let mut round = 0u64;
    let mut rejoins = 0;
    while t0.elapsed() < Duration::from_secs(secs) {
        let t = t0.elapsed().as_secs_f32();
        for (i, (_, g)) in rig.clients.iter().enumerate() {
            let mut g = g.borrow_mut();
            let a = t * 0.3 + i as f32;
            let pos = [100.0 + 30.0 * a.cos(), 200.0 + 30.0 * a.sin(), 30.0];
            g.walk(pos, a, [-9.0 * a.sin(), 9.0 * a.cos(), 0.0]);
            if i % 3 == 0 {
                g.local.weapon = 0x1B06_D571;
                g.local.aim = [100.0, 200.0, 30.4];
                g.local.flags |= flags::AIMING;
                if (t * 4.0) as u64 % 3 == 0 {
                    g.local.flags |= flags::SHOOTING;
                } else {
                    g.local.flags &= !flags::SHOOTING;
                }
            }
        }
        rig.run_for(50);
        if t0.elapsed() > Duration::from_secs(3 * (round + 1)) {
            round += 1;
            // One vanishes (no goodbye) and comes back under its name 2 s later.
            let i = (round as usize * 3) % rig.clients.len();
            let gone = rig.clients.remove(i);
            let name = gone.0.cfg.name.clone();
            rig.run_for(2000);
            drop(gone);
            rig.add(&name, [100.0, 200.0, 30.0], "");
            rejoins += 1;
        }
    }
    rig.until("all in again", |r| r.clients.iter().all(|c| c.0.phase == Phase::Ready));
    rig.until("everyone sees the seven others once", |r| {
        r.clients.iter().all(|c| {
            let w = c.0.world.borrow();
            let mut seen: Vec<String> = w.players.values().map(|p| p.name.clone()).collect();
            seen.sort();
            seen.dedup();
            w.players.len() == 8 && seen.len() == 8
        })
    });
    assert!(rejoins >= 1);
    println!("soak: {secs} s, {rejoins} rejoins, all eight in");
}

/// Bob goes for the driver's seat of Ann's car while her copy sits in it: he is put in a free
/// passenger seat instead of pulling her copy out (their A111 jack guard), once, with no get-in
/// task that could jack her. As on a host's game, his game keeps saying he goes for her seat
/// whatever is done: the first version re-sent him 23 times and she was pulled out in the end.
/// A seat with nobody in it is left alone, and a full car only stops him.
#[test]
fn getting_into_a_players_seat_takes_a_free_one() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [106.0, 200.0, 30.0], "");
    rig.until("both joined", |r| [a, b].iter().all(|i| r.c(*i).phase == Phase::Ready));
    let ida = rig.c(a).me();
    rig.until("each has the other's ped", |r| [a, b].iter().all(|i| r.c(*i).remote_peds().len() == 1));
    let car = {
        let mut g = rig.g(a);
        let car = g.make(EntityKind::Vehicle, CAR, [103.0, 200.0, 30.0], 0.0);
        g.local_vehicle = Some(car);
        car
    };
    rig.until("the car is networked", |r| r.c(a).entity_refs().iter().any(|(_, _, g)| *g == Some(car)));
    let net = rig.c(a).entity_refs().iter().find(|(_, _, g)| *g == Some(car)).unwrap().0;
    let copy = |r: &Rig| r.c(b).entity_refs().iter().find(|(id, _, _)| *id == net).and_then(|e| e.2);
    let ann_at_bobs = |r: &Rig| r.c(b).remote_peds().iter().find(|(id, _)| *id == ida).map(|p| p.1);
    rig.until("Bob sees Ann at the wheel", |r| {
        let (Some(cc), Some(p)) = (copy(r), ann_at_bobs(r)) else { return false };
        r.g(b).entities[&p].vehicle == Some((cc, -1))
    });
    let cc = copy(&rig).unwrap();
    let ann = ann_at_bobs(&rig).unwrap();
    let me = rig.g(b).player.unwrap();
    let guarded = |r: &Rig| r.g(b).logs.iter().filter(|l| l.contains("(jack guard)")).count();
    {
        let mut g = rig.g(b);
        g.board_tasks = true;
        g.stubborn_entering = true;
        g.local_entering = Some((cc, -1));
    }
    rig.run_for(2000);
    assert_eq!(rig.g(b).entities[&me].vehicle, Some((cc, 0)), "put in the first passenger seat");
    assert_eq!(rig.g(b).entities[&ann].vehicle, Some((cc, -1)), "Ann's copy stays at the wheel");
    assert!(rig.g(b).boardings.iter().all(|(p, _)| *p != me), "no get-in task: {:?}", rig.g(b).boardings);
    assert_eq!(guarded(&rig), 1, "once: {:?}", rig.g(b).logs);
    assert!(rig.g(b).logs.iter().any(|l| l.contains("(-1) has another player in it: seated in seat 0")), "{:?}", rig.g(b).logs);
    // Out again, going for a free seat: left alone.
    {
        let mut g = rig.g(b);
        g.entities.get_mut(&me).unwrap().vehicle = None;
        g.local_vehicle = None;
        g.local_seat = None;
        g.local_entering = Some((cc, 1));
    }
    rig.run_for(1000);
    assert_eq!(rig.g(b).local_entering, Some((cc, 1)));
    assert_eq!(rig.g(b).entities[&me].vehicle, None);
    assert_eq!(guarded(&rig), 1);
    // No free seat: stopped, said once, never seated or tasked.
    rig.g(b).passenger_seats.insert(cc, 0);
    rig.g(b).local_entering = Some((cc, -1));
    rig.run_for(2000);
    assert_eq!(rig.g(b).entities[&me].vehicle, None);
    assert_eq!(rig.g(b).entities[&ann].vehicle, Some((cc, -1)));
    assert!(rig.g(b).boardings.iter().all(|(p, _)| *p != me), "{:?}", rig.g(b).boardings);
    assert_eq!(guarded(&rig), 2, "{:?}", rig.g(b).logs);
    // The same, with a game that stops getting in when told.
    rig.g(b).stubborn_entering = false;
    rig.g(b).local_entering = Some((cc, -1));
    rig.run_for(400);
    assert_eq!(rig.g(b).local_entering, None, "the getting-in was stopped");
}

/// Ann fires: the pedestrians of Bob's own game near her copy are sent running from it, once a
/// second at most (their A116 NPC scare); one far off and one in a car are left alone.
#[test]
fn another_players_gunfire_sends_pedestrians_running() {
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add("Ann", [100.0, 200.0, 30.0], "");
    let b = rig.add("Bob", [110.0, 200.0, 30.0], "");
    rig.until("both joined", |r| [a, b].iter().all(|i| r.c(*i).phase == Phase::Ready));
    let ida = rig.c(a).me();
    let copy = |r: &Rig| r.c(b).remote_peds().iter().find(|(id, _)| *id == ida).map(|p| p.1);
    rig.until("Bob has Ann's copy", |r| copy(r).is_some());
    let (near, far, driver) = {
        let mut g = rig.g(b);
        let near = g.make_ambient(EntityKind::Ped, 0x1234, [95.0, 205.0, 30.0]);
        let far = g.make_ambient(EntityKind::Ped, 0x1234, [180.0, 200.0, 30.0]);
        let car = g.make_ambient(EntityKind::Vehicle, CAR, [98.0, 195.0, 30.0]);
        let driver = g.make_ambient(EntityKind::Ped, 0x1234, [98.0, 195.0, 30.0]);
        g.entities.get_mut(&driver).unwrap().vehicle = Some((car, -1));
        (near, far, driver)
    };
    {
        let mut g = rig.g(a);
        g.local.weapon = 0x1B06_D571;
        g.local.flags |= vimp_proto::flags::AIMING;
        g.local.aim = [100.0, 260.0, 30.5];
        g.local.flags |= vimp_proto::flags::SHOOTING;
    }
    rig.run_for(300);
    rig.g(a).local.flags &= !vimp_proto::flags::SHOOTING;
    rig.until("the shots arrived", |r| copy(r).is_some_and(|p| !r.g(b).entities[&p].shots.is_empty()));
    rig.run_for(100);
    let c = copy(&rig).unwrap();
    let scared = rig.g(b).scared.clone();
    assert!(scared.contains(&(c, near)), "the one near runs from Ann's copy: {scared:?}");
    assert!(!scared.iter().any(|(_, p)| *p == far || *p == driver), "{scared:?}");
    assert_eq!(scared.len(), 1, "once for a burst, not a shot: {scared:?}");
}

/// Ann's shared pedestrian is knocked down: Bob's copy goes down too and is not walked meanwhile;
/// it gets up when the original does (their A112 "down", "shot down stays down").
#[test]
fn a_knocked_down_npc_is_down_on_every_screen() {
    const PED: u64 = 0x1112;
    let mut rig = Rig::new(Box::new(OneResource { data: b"x".to_vec(), lie: false }), ServerConfig::default());
    let a = rig.add_sharing("Ann", [100.0, 200.0, 30.0]);
    rig.until("Ann joined", |r| r.c(a).phase == Phase::Ready);
    let b = rig.add_sharing("Bob", [150.0, 200.0, 30.0]);
    rig.until("Bob joined", |r| r.c(b).phase == Phase::Ready);
    let ped = rig.g(a).make_ambient(EntityKind::Ped, PED, [140.0, 200.0, 30.0]);
    let clone = |r: &Rig| r.g(b).entities.iter().find(|(_, e)| e.model == PED && !e.ambient).map(|(k, _)| *k);
    rig.until("Bob has the copy", |r| clone(r).is_some());
    let c = clone(&rig).unwrap();
    assert!(!rig.g(b).entities[&c].down);
    rig.g(a).entities.get_mut(&ped).unwrap().down = true;
    rig.until("the copy goes down", |r| r.g(b).entities[&c].down);
    let lying = rig.g(b).entities[&c].pos;
    rig.g(a).entities.get_mut(&ped).unwrap().pos = [141.0, 200.0, 30.0];
    rig.run_for(300);
    assert_eq!(rig.g(b).entities[&c].pos, lying, "not walked while down");
    assert_eq!(rig.g(b).entities[&c].downs, 1, "knocked down once");
    rig.g(a).entities.get_mut(&ped).unwrap().down = false;
    rig.until("up again with the original", |r| !r.g(b).entities[&c].down);
}
