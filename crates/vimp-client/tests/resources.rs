//! The default resources (../../resources) on a real server over UDP loopback, with two and
//! then three simulated clients running the client scripts: server.cfg boot, downloads,
//! chat events, commands both sides, a server-made and a client-made networked vehicle,
//! state bags, replicated convars, hardcap, and a resource restart while players are on.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use vimp_client::stub::StubGame;
use vimp_client::{Client, ClientConfig, ClientResources, NoClientScripts, Phase};
use vimp_proto::{BagId, EntityKind, Value};
use vimp_server::{Boot, Server};

const PLAYER_MODEL: u64 = 0x6B13_B6B4_3F95_9856;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

struct Rig {
    server: Server,
    clients: Vec<(Client, Rc<RefCell<StubGame>>)>,
    server_log: Vec<String>,
}

impl Rig {
    fn new() -> Self {
        let cfg = std::fs::read_to_string(root().join("server.cfg")).expect("server.cfg");
        // The shipped cfg, on a free loopback port.
        let cfg = cfg.replace("endpoint_add_udp \"0.0.0.0:30120\"", "endpoint_add_udp \"127.0.0.1:0\"");
        let boot = Boot::from_text(&cfg, &root());
        let server = vimp_server::boot(&boot, &[]).expect("server boots");
        let mut r = Self { server, clients: Vec::new(), server_log: Vec::new() };
        r.drain();
        r
    }

    fn drain(&mut self) {
        let l = self.server.take_log();
        self.server_log.extend(l);
    }

    fn add(&mut self, name: &str, pos: [f32; 3]) -> usize {
        let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, pos)));
        let cfg = ClientConfig { name: name.into(), ..Default::default() };
        let mut c = Client::new(cfg, game.clone(), Box::new(NoClientScripts));
        let scripts = ClientResources::new(c.world.clone(), c.game.clone(), None);
        c.set_scripts(Box::new(scripts));
        c.connect(self.server.local_addr());
        self.clients.push((c, game));
        self.clients.len() - 1
    }

    fn step(&mut self) {
        self.server.tick(Instant::now());
        self.drain();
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
        panic!(
            "timed out waiting for: {what}\nserver log: {:#?}\nclient logs: {:#?}\nchat: {:#?}",
            self.server_log,
            self.clients.iter().map(|c| c.1.borrow().logs.clone()).collect::<Vec<_>>(),
            self.clients.iter().map(|c| c.0.ui.chat.iter().map(|l| format!("{}: {}", l.author, l.text)).collect::<Vec<_>>()).collect::<Vec<_>>(),
        );
    }

    fn chat_has(&self, i: usize, needle: &str) -> bool {
        self.clients[i].0.ui.chat.iter().any(|l| l.text.contains(needle))
    }

    fn client_errors(&self) -> Vec<String> {
        self.clients.iter().flat_map(|c| c.1.borrow().logs.iter().filter(|l| l.contains("SCRIPT ERROR") || l.contains("not for this game")).cloned().collect::<Vec<_>>()).collect()
    }
}

#[test]
fn default_resources_two_players() {
    let mut rig = Rig::new();
    let errors: Vec<_> = rig.server_log.iter().filter(|l| l.contains("SCRIPT ERROR") || l.contains("no such resource")).collect();
    assert!(errors.is_empty(), "{errors:#?}\n{:#?}", rig.server_log);
    for r in ["spawnmanager", "sessionmanager", "mapmanager", "chat", "playernames", "hardcap", "rconlog", "basic-gamemode", "example"] {
        assert!(rig.server_log.iter().any(|l| l == &format!("ensured {r}")), "{r} not ensured: {:#?}", rig.server_log);
    }

    let a = rig.add("Ann", [0.0, 0.0, 0.0]);
    rig.until("Ann in", |r| r.clients[a].0.phase == Phase::Ready);
    let b = rig.add("Bob", [5.0, 0.0, 0.0]);
    rig.until("Bob in", |r| r.clients[b].0.phase == Phase::Ready);
    rig.until("join greeting (basic-gamemode -> chat)", |r| r.chat_has(a, "Bob joined (2 players)"));
    rig.until("welcome on first spawn (spawnmanager -> basic-gamemode)", |r| r.chat_has(b, "Welcome. T to chat"));
    assert!(rig.server_log.iter().any(|l| l.contains("RCONLOG") && l.contains("playerActivated")), "rconlog");

    // Replicated convar (setr) reached the client.
    let conv = rig.clients[a].0.world.borrow().bag_get(BagId::Global, "__convar:vimp_welcome").cloned();
    assert_eq!(conv, Some(Value::str("Welcome to vimp")));
    // mapmanager published the gametype.
    let gt = rig.clients[a].0.world.borrow().bag_get(BagId::Global, "gametype").cloned();
    assert_eq!(gt, Some(Value::str("Freeroam")));

    // A client command that round-trips through a server event.
    rig.clients[a].0.chat("/ping");
    rig.until("pong", |r| r.chat_has(a, "pong for Ann"));

    // Chat: through the core, logged by the chat resource on the server.
    rig.clients[b].0.chat("hi all");
    rig.until("Ann sees Bob's chat", |r| r.clients[a].0.ui.chat.iter().any(|l| l.author == "Bob" && l.text == "hi all"));
    assert!(rig.server_log.iter().any(|l| l.contains("Bob: hi all")));

    // A server-made vehicle: both games get one.
    rig.clients[a].0.chat("/servercar buffalo");
    rig.until("server car in both games", |r| (0..2).all(|i| !r.clients[i].1.borrow().of_kind(EntityKind::Vehicle).is_empty()));
    rig.until("its net id in chat", |r| r.chat_has(a, "server vehicle buffalo"));

    // A client-made vehicle: Bob's /car appears for Ann too.
    let before = rig.clients[a].1.borrow().of_kind(EntityKind::Vehicle).len();
    rig.clients[b].0.chat("/car");
    rig.until("Bob's car replicated to Ann", |r| r.clients[a].1.borrow().of_kind(EntityKind::Vehicle).len() > before);
    rig.until("Bob's script got a handle", |r| r.chat_has(b, "vehicle handle"));

    // Player state bag -> server change handler -> GlobalState -> client change handler.
    rig.clients[b].0.chat("/score");
    rig.until("top score announced", |r| r.chat_has(a, "top score 1 by Bob"));

    // /where uses the local ped's position.
    rig.clients[b].0.chat("/where");
    rig.until("where", |r| r.chat_has(b, "spawnpoint 'player' { x = 5.00"));

    // hardcap: lower the cap at run time; a third player is refused with its message.
    rig.server.console("set sv_maxclients 2");
    let c = rig.add("Cat", [0.0; 3]);
    rig.until("Cat refused by hardcap", |r| matches!(&r.clients[c].0.phase, Phase::Failed(w) if w.contains("full")));

    // Restarting a resource with client files while players are on.
    let pongs = |r: &Rig| r.clients[a].0.ui.chat.iter().filter(|l| l.text.contains("pong for Ann")).count();
    let before_restart = pongs(&rig);
    rig.server.console("restart example");
    rig.until("restarted", |r| r.server_log.iter().any(|l| l == "restarted example"));
    for _ in 0..50 {
        rig.step();
    }
    rig.clients[a].0.chat("/ping");
    rig.until("pong after restart", |r| pongs(r) > before_restart);

    let errs = rig.client_errors();
    assert!(errs.is_empty(), "{errs:#?}");
    let serr: Vec<_> = rig.server_log.iter().filter(|l| l.contains("SCRIPT ERROR")).collect();
    assert!(serr.is_empty(), "{serr:#?}");

    // Bob leaves: Ann hears it from basic-gamemode.
    rig.clients[b].0.disconnect("bye");
    // basic-gamemode's line (author "server"), which needs Bob's name in playerDropped.
    rig.until("Bob left", |r| r.clients[a].0.ui.chat.iter().any(|l| l.author == "server" && l.text.starts_with("Bob left")));
}
