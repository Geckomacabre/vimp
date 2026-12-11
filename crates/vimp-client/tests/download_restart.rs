//! A resource restarted (with a changed client file) while a player is still downloading that
//! file: the player gets the new file and stays connected.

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
    restart_twice((4 << 20) + 4096);
}

/// The same with a second version of the same size: the end of the first transfer, complete but
/// of the older version, can arrive before the new one.
#[test]
fn restarting_with_a_same_size_file_mid_download_keeps_the_player() {
    restart_twice(4 << 20);
}

fn restart_twice(second_size: usize) {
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
    let v3 = root.write_big(3, second_size);
    server.console("restart bigres");
    let want = root.cache().join(hex(&vimp_proto::file_hash(&v3)));
    until("the second version is cached", &mut server, &mut client, &mut step, &|c| {
        c.phase == Phase::Ready && !c.status_line.starts_with("downloading resources") && want.exists()
    });
    assert_eq!(std::fs::read(&want).unwrap(), v3);
}

