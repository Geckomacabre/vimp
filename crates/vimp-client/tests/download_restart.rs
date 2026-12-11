//! A resource restarted (with a changed client file) while a player is still downloading that
//! file: the player gets the new file and stays connected. And a game that stops ticking for
//! good is timed out by the server, though the connection's own thread could keep it alive.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use vimp_client::stub::StubGame;
use vimp_client::{Client, ClientConfig, ClientResources, NoClientScripts, Phase};
use vimp_server::Boot;

const PLAYER_MODEL: u64 = 0x6B13_B6B4_3F95_9856;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let root = Self(std::env::temp_dir().join(format!("vimp-restart-{}-{stamp}", std::process::id())));
        let res = root.res();
        std::fs::create_dir_all(res.join("web")).unwrap();
        std::fs::write(res.join("fxmanifest.lua"), "fx_version 'cerulean'\ngame 'gta6'\nclient_script 'client.lua'\nfiles { 'web/*.bin' }\n").unwrap();
        std::fs::write(res.join("client.lua"), "-- client\n").unwrap();
        root.write_big(1, 64 * 1024);
        root
    }

    fn res(&self) -> PathBuf {
        self.0.join("resources/bigres")
    }

    /// web/big.bin: `size` bytes of a pattern seeded by `version`.
    fn write_big(&self, version: u64, size: usize) -> Vec<u8> {
        let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ version;
        let mut data = Vec::with_capacity(size);
        while data.len() < size {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            data.extend_from_slice(&state.to_le_bytes());
        }
        data.truncate(size);
        std::fs::write(self.res().join("web/big.bin"), &data).unwrap();
        data
    }

    fn cache(&self) -> PathBuf {
        self.0.join("cache")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn hex(hash: &[u8]) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn restarting_a_resource_mid_download_keeps_the_player() {
    restart_twice(3, (4 << 20) + 4096);
}

/// The same with a second version of the same size: the end of the first transfer, complete but
/// of the older version, can arrive before the new one.
#[test]
fn restarting_with_a_same_size_file_mid_download_keeps_the_player() {
    restart_twice(3, 4 << 20);
}

/// A restart that changes nothing in the file being downloaded: the transfer starts again from
/// the beginning (the file is not read again) and completes.
#[test]
fn restarting_with_the_file_unchanged_mid_download_keeps_the_player() {
    restart_twice(2, 4 << 20);
}

fn restart_twice(second_version: u64, second_size: usize) {
    let root = Fixture::new();
    let boot = Boot::from_text("endpoint_add_udp \"127.0.0.1:0\"\nensure bigres\n", &root.0);
    let mut server = vimp_server::boot(&boot, &[]).expect("boots");
    let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, [0.0; 3])));
    let cfg = ClientConfig { name: "Ann".into(), cache_dir: Some(root.cache()), ..Default::default() };
    let mut client = Client::new(cfg, game.clone(), Box::new(NoClientScripts));
    client.set_scripts(Box::new(ClientResources::new(client.world.clone(), client.game.clone(), None)));
    client.connect(server.local_addr());

    let mut step = |server: &mut vimp_server::Server, client: &mut Client| {
        server.tick(Instant::now());
        client.tick();
        game.borrow_mut().step();
        std::thread::sleep(Duration::from_millis(2));
    };
    let until = |what: &str, server: &mut vimp_server::Server, client: &mut Client, step: &mut dyn FnMut(&mut vimp_server::Server, &mut Client), f: &dyn Fn(&Client) -> bool| {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(30) {
            step(server, client);
            if let Phase::Failed(why) = &client.phase {
                panic!("{what}: the client failed: {why}\nserver log: {:#?}", server.take_log());
            }
            if f(client) {
                return;
            }
        }
        panic!("timed out waiting for: {what} ({:?} / {})", client.phase, client.status_line);
    };

    until("joined", &mut server, &mut client, &mut step, &|c| c.phase == Phase::Ready);

    // First change: a big file, so its download takes many server ticks.
    root.write_big(2, 4 << 20);
    server.console("restart bigres");
    until("the new file is downloading", &mut server, &mut client, &mut step, &|c| c.status_line.starts_with("downloading resources"));
    for _ in 0..3 {
        step(&mut server, &mut client);
    }

    // Second change while the first is still on its way.
    let v3 = root.write_big(second_version, second_size);
    server.console("restart bigres");
    let want = root.cache().join(hex(&vimp_proto::file_hash(&v3)));
    until("the second version is cached", &mut server, &mut client, &mut step, &|c| {
        c.phase == Phase::Ready && !c.status_line.starts_with("downloading resources") && want.exists()
    });
    assert_eq!(std::fs::read(&want).unwrap(), v3);
}

#[test]
fn a_frozen_game_is_timed_out_by_the_server() {
    let root = Fixture::new();
    let boot = Boot::from_text("endpoint_add_udp \"127.0.0.1:0\"\nensure bigres\n", &root.0);
    let mut server = vimp_server::boot(&boot, &[]).expect("boots");
    let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, [0.0; 3])));
    let cfg = ClientConfig {
        name: "Ann".into(),
        cache_dir: Some(root.cache()),
        game_stall: Duration::from_secs(2),
        ..Default::default()
    };
    let mut client = Client::new(cfg, game.clone(), Box::new(NoClientScripts));
    client.connect(server.local_addr());
    let t = Instant::now();
    while client.phase != Phase::Ready {
        assert!(t.elapsed() < Duration::from_secs(20), "joined: {:?} / {}", client.phase, client.status_line);
        server.tick(Instant::now());
        client.tick();
        game.borrow_mut().step();
        std::thread::sleep(Duration::from_millis(2));
    }
    // A long frame (shorter than game_stall): the connection keeps itself alive.
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(1500) {
        server.tick(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(server.world.borrow().active().count(), 1, "kept through a long frame");
    // The game hangs for good: game_stall, then the server's 10 s timeout.
    let t = Instant::now();
    while server.world.borrow().active().count() > 0 {
        assert!(t.elapsed() < Duration::from_secs(20), "a hung game was never timed out");
        server.tick(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(t.elapsed() >= Duration::from_secs(9), "timed out after the stall, not at once");
    drop(client);
}
