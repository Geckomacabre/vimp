//! Exercise joins over UDP with an ox_inventory-sized manifest, a slow game and a stalled frame.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use vimp_client::prefetch_resources;
use vimp_client::stub::StubGame;
use vimp_client::{Client, ClientConfig, ClientResources, NoClientScripts, Phase};
use vimp_net::Lossy;
use vimp_server::Boot;

const PLAYER_MODEL: u64 = 0x6B13_B6B4_3F95_9856;
const FILES: usize = 270;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = Self(
            std::env::temp_dir().join(format!("vimp-download-{}-{stamp}", std::process::id())),
        );
        let res = root.0.join("resources/bigres");
        std::fs::create_dir_all(res.join("web")).unwrap();
        std::fs::write(res.join("fxmanifest.lua"), "fx_version 'cerulean'\ngame 'gta6'\nclient_script 'client.lua'\nfiles { 'web/*.bin' }\n").unwrap();
        std::fs::write(res.join("client.lua"), "-- client\n").unwrap();

        let mut state = 0x1234_5678_9ABC_DEF0u64;
        for i in 0..FILES {
            let size = if i == 0 { 512 * 1024 } else { 16 * 1024 };
            let mut data = Vec::with_capacity(size);
            while data.len() < size {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                data.extend_from_slice(&state.to_le_bytes());
            }
            std::fs::write(res.join(format!("web/f{i:03}.bin")), data).unwrap();
        }
        root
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

struct Join {
    elapsed: Duration,
    progress: Vec<String>,
    sent_packets: u64,
}

fn join(root: &Fixture, pause_game: bool) -> Join {
    let boot = Boot::from_text("endpoint_add_udp \"127.0.0.1:0\"\nensure bigres\n", &root.0);
    let mut server = vimp_server::boot(&boot, &[]).expect("boots");
    server.net.set_lossy(Lossy {
        drop_percent: 2,
        seed: 7,
    });
    let game = Rc::new(RefCell::new(StubGame::new(PLAYER_MODEL, [0.0; 3])));
    let cfg = ClientConfig {
        name: "Ann".into(),
        cache_dir: Some(root.cache()),
        ..Default::default()
    };
    let mut client = Client::new(cfg, game.clone(), Box::new(NoClientScripts));
    client.set_scripts(Box::new(ClientResources::new(
        client.world.clone(),
        client.game.clone(),
        None,
    )));
    client.connect(server.local_addr());

    let start = Instant::now();
    let mut next_client = start;
    let mut pause_started = None;
    let mut packets_before_pause = 0;
    let mut progress = Vec::new();
    while start.elapsed() < Duration::from_secs(40) {
        let now = Instant::now();
        server.tick(now);
        let conn = server
            .world
            .borrow()
            .players
            .values()
            .next()
            .map(|p| p.conn);
        let sent_packets = conn
            .and_then(|id| server.net.stats(id))
            .map_or(0, |s| s.sent_packets);
        if let (Some(paused), Some(id)) = (pause_started, conn) {
            assert!(server.net.quiet_for(id, now).unwrap() < Duration::from_secs(3));
            if now >= next_client && now - paused >= Duration::from_secs(11) {
                assert!(
                    sent_packets > packets_before_pause + 100,
                    "no download traffic during the paused game frame"
                );
            }
        }
        if now >= next_client {
            client.tick();
            game.borrow_mut().step();
            next_client = Instant::now() + Duration::from_millis(120);
            if client.status_line.starts_with("downloading resources") {
                assert!(
                    game.borrow()
                        .hud
                        .as_deref()
                        .is_some_and(|hud| hud.contains(&client.status_line))
                );
                if progress.last() != Some(&client.status_line) {
                    progress.push(client.status_line.clone());
                }
                if pause_game && pause_started.is_none() {
                    let paused = Instant::now();
                    pause_started = Some(paused);
                    packets_before_pause = sent_packets;
                    next_client = paused + Duration::from_secs(11);
                }
            }
            match client.phase {
                Phase::Ready => {
                    assert!(
                        !game
                            .borrow()
                            .hud
                            .as_deref()
                            .is_some_and(|hud| hud.contains("downloading resources"))
                    );
                    return Join {
                        elapsed: start.elapsed(),
                        progress,
                        sent_packets,
                    };
                }
                Phase::Failed(_) | Phase::Idle => panic!("{}", client.status_line),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!(
        "join did not finish: {:?} / {}",
        client.phase, client.status_line
    );
}

#[test]
fn slow_join_survives_a_paused_game_and_reuses_the_hash_cache() {
    let root = Fixture::new();
    let cold = join(&root, true);
    assert!(cold.elapsed >= Duration::from_secs(11));
    assert!(cold.progress.len() > 2, "{:?}", cold.progress);
    assert_eq!(std::fs::read_dir(root.cache()).unwrap().count(), FILES + 2);

    let warm = join(&root, false);
    assert!(warm.progress.is_empty(), "{:?}", warm.progress);
    assert!(warm.sent_packets * 10 < cold.sent_packets);
    eprintln!(
        "cold join with an 11 s game pause: {:?}; cached join: {:?}",
        cold.elapsed, warm.elapsed
    );
}

#[test]
fn launcher_prefetch_caches_files_before_the_game_join() {
    let root = Fixture::new();
    let boot = Boot::from_text("endpoint_add_udp \"127.0.0.1:0\"\nensure bigres\n", &root.0);
    let mut server = vimp_server::boot(&boot, &[]).expect("boots");
    let target = server.local_addr().to_string();
    let cache = root.cache();
    let corrupt = root.0.join("resources/bigres/web/f000.bin");
    let key = vimp_proto::file_hash(&std::fs::read(corrupt).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join(key), "corrupt cache entry").unwrap();
    let worker = std::thread::spawn(move || {
        let cfg = ClientConfig {
            name: "Ann".into(),
            cache_dir: Some(cache),
            ..Default::default()
        };
        let mut updates = Vec::new();
        let result = prefetch_resources(cfg, &target, |progress| updates.push(progress), || false);
        (result, updates)
    });
    let start = Instant::now();
    let mut log = Vec::new();
    while !worker.is_finished() || !server.world.borrow().players.is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "prefetch did not complete and release its player slot"
        );
        server.tick(Instant::now());
        log.extend(server.take_log());
        assert_eq!(server.world.borrow().active().count(), 0);
        std::thread::sleep(Duration::from_millis(2));
    }
    let (result, updates) = worker.join().unwrap();
    let final_progress = result.expect("prefetch completes");
    assert!(updates.iter().any(|p| p.bytes_done < p.bytes_total));
    assert_eq!(updates.last(), Some(&final_progress));
    assert_eq!(final_progress.files_done, FILES + 2);
    assert_eq!(final_progress.bytes_done, final_progress.bytes_total);
    assert!(log.iter().any(|line| line.starts_with("connecting: Ann")));
    assert!(!log.iter().any(|line| line.starts_with("joined:")));
    assert!(
        join(&root, false).progress.is_empty(),
        "the game fetches no files from a warm cache"
    );
}
