//! vimp-ghost: a second player for testing with one game.
//!
//! It joins a vimp server like any player, with no game behind it (vimp's `StubGame`), and plays
//! back another player's movement `--delay` seconds later: on foot as their model, and in a car of
//! the same model when they drive (its pitch and roll as theirs). Hosting in your game and running
//!
//!     vimp-ghost.exe --follow Gecko
//!
//! shows a second player walking and driving your own path a few seconds behind you: remote cars
//! (smoothness, shaking at rest), map blips, shooting a player and population sharing can be
//! tried with one game.
//!
//!     vimp-ghost [--server 127.0.0.1:30120] [--name Ghost] [--follow NAME] [--delay 8]
//!                [--password X] [--session FILE --token TOKEN]
//!
//! `--session` joins what a launcher session file names (as the game would, used once).
//!
//! As a test bot (after ReVIved-MP's bots, DerpyLeader):
//!
//!     --shoot NAME [--shoot-every 1.5] [--hit 25]   aim at NAME and fire a burst every 1.5 s; with
//!                                                  --hit, each burst hurts NAME by 25 (a real hit)
//!     --vanish-at 30 [--vanish-for 20]             at 30 s stop dead (no goodbye, as a crash), come
//!                                                  back 20 s later under the same name
//!     --replay FILE [--track NAME]                 play NAME's part of a server recording
//!                                                  (`sv_record`) in a loop instead of following
//!     --traffic 4                                  with --replay: 4 cars driving the recorded roads

use std::cell::RefCell;
use std::collections::VecDeque;
use std::net::{SocketAddr, ToSocketAddrs};
use std::rc::Rc;
use std::time::{Duration, Instant};

use vimp_client::bot::{self, Bursts, Track};
use vimp_client::interp::{lerp_angle, Sample};
use vimp_client::stub::StubGame;
use vimp_client::{Client, ClientConfig, NoClientScripts, Phase, PopulationConfig};
use vimp_proto::{EntityKind, PlayerState};

struct Args {
    server: SocketAddr,
    name: String,
    follow: Option<String>,
    delay: Duration,
    /// The closest it comes to the followed player (m) on foot, and when either is in a car: its
    /// replay waits there until they move on (it drove into their parked car, 2026-12-08).
    gap: f32,
    car_gap: f32,
    password: String,
    /// Drive in a circle here (no one followed): for testing vimp with no game at all.
    circle: Option<[f32; 3]>,
    /// Everything printed is also written here.
    log: Option<std::path::PathBuf>,
    shoot: Option<String>,
    shoot_every: Duration,
    hit: u16,
    vanish_at: Option<Duration>,
    vanish_for: Duration,
    replay: Option<std::path::PathBuf>,
    track: Option<String>,
    traffic: usize,
}

fn args() -> Result<Args, String> {
    let mut a = Args {
        server: "127.0.0.1:30120".parse().expect("literal"),
        name: "Ghost".into(),
        follow: None,
        delay: Duration::from_secs(8),
        gap: 2.0,
        car_gap: 12.0,
        password: String::new(),
        circle: None,
        log: None,
        shoot: None,
        shoot_every: Duration::from_millis(1500),
        hit: 0,
        vanish_at: None,
        vanish_for: Duration::from_secs(20),
        replay: None,
        track: None,
        traffic: 0,
    };
    let secs = |k: &str, v: String| v.parse::<f32>().map_err(|e| format!("{k}: {e}")).map(|x| Duration::from_secs_f32(x.clamp(0.0, 86400.0)));
    let (mut session_file, mut session_token): (Option<String>, Option<String>) = (None, None);
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().ok_or_else(|| format!("{k} needs a value"));
        match k.as_str() {
            "--server" => {
                let s = v()?;
                let s = if s.contains(':') { s } else { format!("{s}:30120") };
                a.server = s.to_socket_addrs().map_err(|e| format!("--server {s}: {e}"))?.next().ok_or("--server: no address")?;
            }
            "--name" => a.name = v()?,
            "--session" => session_file = Some(v()?),
            "--token" => session_token = Some(v()?),
            "--follow" => a.follow = Some(v()?),
            "--delay" => a.delay = Duration::from_secs_f32(v()?.parse::<f32>().map_err(|e| format!("--delay: {e}"))?.clamp(0.0, 60.0)),
            "--password" => a.password = v()?,
            "--gap" => a.gap = v()?.parse::<f32>().map_err(|e| format!("--gap: {e}"))?.clamp(0.0, 50.0),
            "--car-gap" => a.car_gap = v()?.parse::<f32>().map_err(|e| format!("--car-gap: {e}"))?.clamp(0.0, 100.0),
            "--circle" => {
                let t = v()?;
                let n: Vec<f32> = t.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if n.len() != 3 {
                    return Err("--circle x,y,z".into());
                }
                a.circle = Some([n[0], n[1], n[2]]);
            }
            "--log" => a.log = Some(v()?.into()),
            "--shoot" => a.shoot = Some(v()?),
            "--shoot-every" => a.shoot_every = secs(&k, v()?)?,
            "--hit" => a.hit = v()?.parse::<u16>().map_err(|e| format!("--hit: {e}"))?.min(1000),
            "--vanish-at" => a.vanish_at = Some(secs(&k, v()?)?),
            "--vanish-for" => a.vanish_for = secs(&k, v()?)?,
            "--replay" => a.replay = Some(v()?.into()),
            "--track" => a.track = Some(v()?),
            "--traffic" => a.traffic = v()?.parse::<usize>().map_err(|e| format!("--traffic: {e}"))?.min(32),
            "-h" | "--help" => return Err("usage: vimp-ghost [--server 127.0.0.1:30120] [--name Ghost] [--follow NAME] [--delay 8] [--password X] [--session FILE --token TOKEN] [--gap 2] [--car-gap 12] [--circle x,y,z] [--log FILE] [--shoot NAME [--shoot-every S] [--hit N]] [--vanish-at S [--vanish-for S]] [--replay FILE [--track NAME] [--traffic N]]".into()),
            _ => return Err(format!("unknown option {k} (--help)")),
        }
    }
    if let Some(file) = session_file {
        let token = session_token.ok_or("--session needs --token")?;
        let s = vimp_client::session::take(&token, std::path::Path::new(&file), vimp_client::session::now_s())?;
        let vimp_proto::session::SessionMode::Join { target, password } = s.mode else { return Err("--session: a host session (the ghost only joins)".into()) };
        match vimp_proto::joincode::parse_join(&target, 30120) {
            Some(vimp_proto::joincode::JoinTarget::Addr(addr)) => a.server = addr,
            _ => return Err(format!("--session: not an address: {target}")),
        }
        a.password = password;
    }
    Ok(a)
}

/// One moment of the followed player: their state, and their car if driving.
#[derive(Clone, Copy)]
struct Moment {
    at: Instant,
    state: PlayerState,
    car: Option<Car>,
}

/// The followed player's car detail (its looks, lock, damage), sent on as the ghost car's own.
type CarDetail = Option<vimp_proto::VehicleDetail>;

/// The followed player's car: its model, its rotation as this client's copy shows it, and the
/// steering and pedals they sent (replayed as the ghost's own, so its followers get them too).
#[derive(Clone, Copy)]
struct Car {
    model: u64,
    rot: [f32; 3],
    steering: Option<f32>,
    pedals: Option<[f32; 3]>,
}

/// Prints a line and appends it to the `--log` file.
macro_rules! say {
    ($($t:tt)*) => {{
        let line = format!($($t)*);
        println!("{line}");
        if let Some(p) = LOG.get() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{} {line}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()));
            }
        }
    }};
}

static LOG: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

fn main() {
    let a = match args() {
        Ok(a) => a,
        Err(e) => {
            say!("{e}");
            std::process::exit(2);
        }
    };
    if let Some(p) = &a.log {
        let _ = LOG.set(p.clone());
    }
    // A recording to play back (--replay): the player's track, and roads for --traffic.
    let (track, roads) = match &a.replay {
        Some(path) => {
            let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
                say!("vimp-ghost: --replay {}: {e}", path.display());
                std::process::exit(2);
            });
            let rows = vimp_proto::recording::parse(&text);
            let Some(t) = Track::of(&rows, a.track.as_deref(), false) else {
                say!("vimp-ghost: --replay: no track{} in {} rows", a.track.as_deref().map(|n| format!(" for {n}")).unwrap_or_default(), rows.len());
                std::process::exit(2);
            };
            let roads = Track::of(&rows, Some(t.name()), true).unwrap_or_else(|| t.clone());
            say!("vimp-ghost: replaying {} ({:.0} s, looped)", t.name(), t.len_ms() as f32 / 1000.0);
            (Some(t), Some(roads))
        }
        None => (None, None),
    };
    if a.traffic > 0 && roads.is_none() {
        say!("vimp-ghost: --traffic needs --replay (the cars drive its roads)");
        std::process::exit(2);
    }
    let mut bursts = Bursts::new(a.shoot_every.as_millis() as u64);
    let mut vanished = false;
    let mut replay_car: Option<(u64, vimp_client::GameRef)> = None;
    let mut traffic: Vec<(vimp_client::GameRef, bool)> = Vec::new();
    let mut ready_at = Instant::now();
    let mut game = Rc::new(RefCell::new(StubGame::new(0, [0.0; 3])));
    // Shares population when the real game does (shared_population = 1 there), always as the
    // follower: it has no game (a follower of it deleted its own NPCs and traffic and got none back,
    // 2026-12-08). The lowest priority, and the game hosting the server is player 1, first on ties.
    let population = PopulationConfig { enabled: true, priority: 1, ..Default::default() };
    let cfg = ClientConfig { name: a.name.clone(), password: a.password.clone(), population, ..Default::default() };
    let mut c = Client::new(cfg.clone(), game.clone(), Box::new(NoClientScripts));
    c.connect(a.server);
    say!("vimp-ghost: joining {} as {} ({} s behind)", a.server, a.name, a.delay.as_secs_f32());

    let mut seen: VecDeque<Moment> = VecDeque::new();
    let mut target: Option<u16> = None;
    let mut car: Option<(u64, vimp_client::GameRef)> = None;
    let mut ready_said = false;
    let started = Instant::now();
    let mut circle_car: Option<vimp_client::GameRef> = None;
    let mut last_log = Instant::now();
    // Distinct states of the followed player received since the last log line (its update rate here).
    let mut received = 0u32;
    let mut their_detail: CarDetail = None;
    // How much longer than `delay` the replay runs behind: it grows while the ghost waits at its gap.
    let mut held_back = Duration::ZERO;
    // The followed player's last vehicle: once they step out of it (onto a boat deck to fish), it still
    // sits there, and the ghost's boat drove into it (2026-12-08).
    let mut their_last_vehicle = 0u32;
    let mut last_frame = Instant::now();
    let mut holding = false;
    // Parking sense (2026-12-09: its car drove into theirs where they had parked). Driving to where
    // they parked, it parks its own car short of theirs, leaves it there (`left_car`) and walks over to
    // their path: `walk_over` is how far it is off that path then, and over how long that shrinks to 0.
    let mut left_car: Option<vimp_client::GameRef> = None;
    let mut walk_over: Option<([f32; 2], Instant, f32)> = None;
    // Its car was destroyed (shot or rammed: its health is taken here, as a game's would be): the
    // wreck is left where it is and the ghost waits by it until then before taking a new one.
    let mut wrecked_until: Option<Instant> = None;
    loop {
        let frame = Instant::now();
        let dt = frame.duration_since(last_frame);
        last_frame = frame;
        c.tick();
        game.borrow_mut().step();
        let logs = std::mem::take(&mut game.borrow_mut().logs);
        for l in logs {
            say!("{l}");
        }
        // --vanish-at: stop dead (no goodbye, no heartbeats, as a crashed game), then join again.
        if let Some(at) = a.vanish_at.filter(|at| !vanished && started.elapsed() >= *at) {
            vanished = true;
            say!("vimp-ghost: vanishing for {:.0} s (no goodbye)", a.vanish_for.as_secs_f32());
            std::thread::sleep(a.vanish_for);
            let _ = at;
            game = Rc::new(RefCell::new(StubGame::new(0, [0.0; 3])));
            c = Client::new(cfg.clone(), game.clone(), Box::new(NoClientScripts));
            c.connect(a.server);
            ready_said = false;
            car = None;
            circle_car = None;
            replay_car = None;
            traffic.clear();
            seen.clear();
            target = None;
            say!("vimp-ghost: back, joining {} as {}", a.server, a.name);
            continue;
        }
        if let (Some(t), true) = (&track, ready_said) {
            // --replay: the recorded player's part, looped; --traffic: cars along its roads.
            let ms = ready_at.elapsed().as_millis() as u64;
            let (s, car_model) = t.at(ms);
            let mut g = game.borrow_mut();
            g.local = PlayerState { time_ms: g.local.time_ms, vehicle: 0, seat: 0, flags: s.flags & !(vimp_proto::flags::SHOOTING), ..s };
            if car_model != 0 {
                let r = match replay_car {
                    Some((m, r)) if m == car_model && g.entities.contains_key(&r) => r,
                    _ => {
                        if let Some((_, old)) = replay_car.take() {
                            g.entities.remove(&old);
                        }
                        let r = g.make(EntityKind::Vehicle, car_model, s.pos, s.heading);
                        replay_car = Some((car_model, r));
                        r
                    }
                };
                g.local_vehicle = Some(r);
                if let Some(v) = g.entities.get_mut(&r) {
                    v.rot = [0.0, 0.0, s.heading];
                }
            } else {
                if let Some((_, old)) = replay_car.take() {
                    g.entities.remove(&old);
                }
                g.local_vehicle = None;
            }
            g.walk(s.pos, s.heading, s.vel);
            if let Some(roads) = &roads {
                let model = roads.car_model().unwrap_or(1);
                while traffic.len() < a.traffic {
                    let (st, _) = roads.at(ms + bot::spread(roads.len_ms(), traffic.len(), a.traffic));
                    traffic.push((g.make(EntityKind::Vehicle, model, st.pos, st.heading), false));
                }
                for (i, (r, _)) in traffic.iter().enumerate() {
                    let (st, _) = roads.at(ms + bot::spread(roads.len_ms(), i, a.traffic));
                    if let Some(v) = g.entities.get_mut(r) {
                        v.pos = st.pos;
                        v.heading = st.heading;
                        v.rot = [0.0, 0.0, st.heading];
                        v.vel = st.vel;
                    }
                }
            }
            drop(g);
            let before = traffic.iter().filter(|t| t.1).count();
            for (r, shared) in traffic.iter_mut() {
                if !*shared {
                    *shared = c.network_entity(*r, EntityKind::Vehicle);
                }
            }
            let now_shared = traffic.iter().filter(|t| t.1).count();
            if now_shared > before && now_shared == traffic.len() {
                say!("vimp-ghost: {now_shared} traffic cars driving {}'s roads", roads.as_ref().map_or("", |r| r.name()));
            }
            aim_and_shoot(&a, &c, &game, &mut bursts, ms, &mut target);
            if last_log.elapsed() > Duration::from_secs(10) {
                last_log = Instant::now();
                say!("vimp-ghost: replaying at {:.0} {:.0}{}", s.pos[0], s.pos[1], if car_model != 0 { ", driving" } else { "" });
            }
            sleep_frame(frame);
            continue;
        }
        if let (Some(ctr), true) = (a.circle, ready_said) {
            // A car driving a 30 m circle at 15 m/s (model 1: whatever the other side makes of it).
            let t = started.elapsed().as_secs_f32() * 0.5;
            let pos = [ctr[0] + 30.0 * t.cos(), ctr[1] + 30.0 * t.sin(), ctr[2]];
            let vel = [-15.0 * t.sin(), 15.0 * t.cos(), 0.0];
            let heading = vel[1].atan2(vel[0]) - std::f32::consts::FRAC_PI_2;
            let mut g = game.borrow_mut();
            if circle_car.is_none() {
                circle_car = Some(g.make(EntityKind::Vehicle, 1, pos, heading));
            }
            g.local_vehicle = circle_car;
            g.walk(pos, heading, vel);
            drop(g);
            if last_log.elapsed() > Duration::from_secs(10) {
                last_log = Instant::now();
                say!("vimp-ghost: circling at {:.0} {:.0}", pos[0], pos[1]);
            }
            aim_and_shoot(&a, &c, &game, &mut bursts, started.elapsed().as_millis() as u64, &mut target);
            sleep_frame(frame);
            continue;
        }
        match &c.phase {
            Phase::Failed(why) => {
                say!("vimp-ghost: {why}");
                std::process::exit(1);
            }
            Phase::Ready if !ready_said => {
                say!("vimp-ghost: in, as player {}", c.me());
                ready_said = true;
                ready_at = Instant::now();
            }
            _ => {}
        }
        if ready_said && a.shoot.is_some() && a.follow.is_none() {
            // Only shooting: stand where it joined and fire at them.
            aim_and_shoot(&a, &c, &game, &mut bursts, started.elapsed().as_millis() as u64, &mut target);
        } else if ready_said && track.is_none() {
            let now = Instant::now();
            // Who to follow: the named player, else the first other one.
            {
                let w = c.world.borrow();
                let me = w.me;
                let found = w.players.iter().find(|(id, p)| **id != me && a.follow.as_deref().is_none_or(|n| p.name.eq_ignore_ascii_case(n)));
                let id = found.map(|(id, _)| *id);
                if id != target {
                    match found {
                        Some((id, p)) => say!("vimp-ghost: following {} [{id}]", p.name),
                        None => say!("vimp-ghost: nobody to follow yet"),
                    }
                    target = id;
                    seen.clear();
                }
                if let Some(state) = target.and_then(|t| w.players.get(&t)).and_then(|p| p.state) {
                    // Their car: its model, and its rotation as this client's copy of it shows it.
                    let car = (state.vehicle != 0)
                        .then(|| w.entities.get(&state.vehicle))
                        .flatten()
                        .filter(|e| e.kind == EntityKind::Vehicle)
                        .map(|e| {
                            let latest = c.entity_latest(state.vehicle);
                            let known = |f: u16| latest.filter(|s| s.vehicle_known & f != 0);
                            Car {
                                model: e.model,
                                rot: latest.map(|s| s.rot).unwrap_or([0.0, 0.0, state.heading]),
                                steering: known(vimp_proto::vehicle_flags::STEER).map(|s| f32::from(s.steer) / 127.0),
                                pedals: known(vimp_proto::vehicle_flags::PEDALS).map(|s| {
                                    [f32::from(s.throttle) / 127.0, f32::from(s.brake) / 255.0, if s.handbrake { 1.0 } else { 0.0 }]
                                }),
                            }
                        });
                    if seen.back().is_none_or(|m| m.state.time_ms != state.time_ms)
                        && state.vehicle != 0
                        && let Some(path) = std::env::var_os("VIMP_GHOST_CAR_TRACE")
                    {
                        // Their car as received: its rotation against the direction it moves (to tell a stuck
                        // heading sent from one relayed wrong).
                        use std::io::Write;
                        if let Some(es) = c.entity_latest(state.vehicle)
                            && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
                        {
                            let sp = es.vel[0].hypot(es.vel[1]);
                            let mv = if sp > 0.5 { (-es.vel[0]).atan2(es.vel[1]).to_degrees() } else { f32::NAN };
                            let _ = writeln!(f, "{},{},{},{:.1},{:.1},{:.2},{:.1}", state.time_ms, state.vehicle, es.time_ms, es.rot[2].to_degrees(), mv, sp, state.heading.to_degrees());
                        }
                    }
                    if state.vehicle != 0 {
                        their_last_vehicle = state.vehicle;
                        their_detail = c.vehicle_detail_of(state.vehicle).cloned();
                    }
                    if seen.back().is_none_or(|m| m.state.time_ms != state.time_ms) {
                        seen.push_back(Moment { at: now, state, car });
                        received += 1;
                    }
                }
            }
            // Play back the moment `delay` ago.
            let due = now.checked_sub(a.delay + held_back).unwrap_or(now);
            while seen.len() > 1 && seen[1].at <= due {
                seen.pop_front();
            }
            // Blended between the two moments around then (stepping from one to the next, re-sent on
            // the ghost's own 20 Hz clock, made it jerk and snap on the host's screen).
            let blended = match (seen.front().copied(), seen.get(1).copied()) {
                (Some(m0), Some(m1)) if m0.at <= due && m1.at > m0.at => {
                    let t = (due - m0.at).as_secs_f32() / (m1.at - m0.at).as_secs_f32();
                    let t = t.clamp(0.0, 1.0);
                    let car = match (m0.car, m1.car) {
                        (Some(c0), Some(c1)) if c0.model == c1.model => {
                            let (r0, r1) = (c0.rot, c1.rot);
                            let mix = |a: f32, b: f32| a + (b - a) * t;
                            Some(Car {
                                rot: [lerp_angle(r0[0], r1[0], t), lerp_angle(r0[1], r1[1], t), lerp_angle(r0[2], r1[2], t)],
                                steering: match (c0.steering, c1.steering) {
                                    (Some(a), Some(b)) => Some(mix(a, b)),
                                    (a, b) => if t < 0.5 { a } else { b },
                                },
                                pedals: match (c0.pedals, c1.pedals) {
                                    (Some(a), Some(b)) => Some([mix(a[0], b[0]), mix(a[1], b[1]), if t < 0.5 { a[2] } else { b[2] }]),
                                    (a, b) => if t < 0.5 { a } else { b },
                                },
                                ..c0
                            })
                        }
                        (c0, c1) => if t < 0.5 { c0 } else { c1 },
                    };
                    Some(Moment { at: due, state: PlayerState::lerp(&m0.state, &m1.state, t), car })
                }
                (Some(m0), _) if m0.at <= due => Some(m0),
                _ => None,
            };
            // It wears what the followed player wears (their look, sent on as its own), so a ghost test shows
            // clothes sync too; it was sent nothing and its replica was bare (2026-12-08).
            if let Some((_, items)) = target.and_then(|t| c.look_of(t)) {
                let mut g = game.borrow_mut();
                if let Some(me) = g.player
                    && let Some(e) = g.entities.get_mut(&me)
                    && e.look != items
                {
                    e.look = items.to_vec();
                }
            }
            // And carries what they carry (their loadout, sent on as its own), so loadout sync can be
            // tested with the ghost: it reported 0 weapons (2026-12-09).
            if let Some(weapons) = target.and_then(|t| c.loadout_of(t)) {
                let mut g = game.borrow_mut();
                if let Some(me) = g.player
                    && let Some(e) = g.entities.get_mut(&me)
                    && e.carried != weapons
                {
                    e.carried = weapons.to_vec();
                }
            }
            // Too near where the followed player is now: wait there (the replay clock stands still)
            // until they move on, standing or braking.
            let live_now = seen.back().map(|x| (x.state.pos, x.state.vehicle != 0));
            let their_car_pos = (their_last_vehicle != 0).then(|| c.entity_latest(their_last_vehicle).map(|s| s.pos)).flatten();
            let ghost_has_car = car.is_some();
            let blended = blended.map(|mut m| {
                if let Some((live, live_in_car)) = live_now {
                    let flat = |p: [f32; 3]| ((p[0] - m.state.pos[0]).powi(2) + (p[1] - m.state.pos[1]).powi(2)).sqrt();
                    // The nearer of them and the vehicle they left, while they are still by it (a car they
                    // parked and walked away from must not keep the replay from parking there).
                    // Driving, their parked car counts however far they walked from it: the replay is
                    // heading to park where it stands.
                    let driving = ghost_has_car || m.car.is_some();
                    let by_it = their_car_pos.filter(|v| !live_in_car && (driving || (v[0] - live[0]).hypot(v[1] - live[1]) < 15.0));
                    let d = by_it.map_or(flat(live), |v| flat(live).min(flat(v)));
                    // The car gap holds while the ghost still has its car (the replay stepping out of it
                    // near them dropped it to the 2 m walking gap and its boat drifted into theirs).
                    let gap = if live_in_car || m.car.is_some() || ghost_has_car { a.car_gap } else { a.gap };
                    let near = d < gap;
                    if near != holding {
                        holding = near;
                        if near {
                            say!("vimp-ghost: waiting {gap:.0} m behind them");
                        }
                    }
                    if near {
                        // Capped at 30 min: at 60 s it ran on while they stood fishing and its boat crept into theirs.
                        held_back = (held_back + dt).min(Duration::from_secs(1800));
                        m.state.vel = [0.0; 3];
                        if let Some(c) = m.car.as_mut() {
                            c.pedals = Some([0.0, 1.0, 0.0]);
                        }
                    } else if !held_back.is_zero() {
                        // Make the wait up again once they move on: the stretch they stood still through
                        // (the wait itself) plays 4x, moving plays 1.25x, until it is `delay` behind again.
                        // It never caught up, and after 5 min of fishing it followed 5 min late (2026-12-08).
                        let still = m.state.vel[0].hypot(m.state.vel[1]) < 0.3;
                        let drain = if still { dt * 3 } else { dt / 4 };
                        held_back = held_back.saturating_sub(drain);
                        if held_back.is_zero() {
                            say!("vimp-ghost: caught up ({:.0} s behind again)", a.delay.as_secs_f32());
                        }
                    }
                }
                m
            });
            // A destroyed car: leave the wreck, wait 10 s by it, then go on (a new car is made).
            if let Some((_, r)) = car
                && game.borrow().entities.get(&r).is_some_and(|e| e.health <= 0)
            {
                let mut g = game.borrow_mut();
                car = None;
                if let Some(old) = left_car.replace(r) {
                    g.entities.remove(&old);
                }
                g.local_vehicle = None;
                wrecked_until = Some(now + Duration::from_secs(10));
                say!("vimp-ghost: its car was destroyed; waiting by the wreck");
            }
            if let Some(until) = wrecked_until {
                if now < until {
                    held_back += dt;
                    sleep_frame(frame);
                    continue;
                }
                wrecked_until = None;
            }
            // Held short of their parked car while the replay still drives: park here and skip to
            // the moment they got out (once that is `delay` old), then walk over to their path.
            if let (Some(cur), Some(p), Some((_, false))) = (blended.as_ref(), their_car_pos, live_now)
                && cur.car.is_some()
                && (p[0] - cur.state.pos[0]).hypot(p[1] - cur.state.pos[1]) < a.car_gap + 2.0
                && let Some(exit) = seen.iter().find(|x| x.at > cur.at && x.car.is_none()).copied()
                && let Some(hb) = now.checked_sub(a.delay).and_then(|t| t.checked_duration_since(exit.at))
            {
                let mut g = game.borrow_mut();
                let here = g.local.pos;
                let off = [here[0] - exit.state.pos[0], here[1] - exit.state.pos[1]];
                let over = (off[0].hypot(off[1]) / 1.4).clamp(2.0, 12.0);
                walk_over = Some((off, Instant::now(), over));
                if let Some((_, r)) = car.take() {
                    if let Some(v) = g.entities.get_mut(&r) {
                        v.vel = [0.0; 3];
                        v.pedals = Some([0.0, 1.0, 0.0]);
                    }
                    if let Some(old) = left_car.replace(r) {
                        g.entities.remove(&old);
                    }
                }
                g.local_vehicle = None;
                held_back = hb;
                holding = false;
                say!("vimp-ghost: parked {:.0} m short of their car; walking over", off[0].hypot(off[1]));
                drop(g);
                sleep_frame(frame);
                continue;
            }
            if let Some(m) = blended {
                let mut g = game.borrow_mut();
                let mut s = m.state;
                // Walking over from where it parked: off their path by `off`, shrinking to 0.
                if let Some((off, t0, over)) = walk_over {
                    let k = t0.elapsed().as_secs_f32() / over;
                    if k >= 1.0 || m.car.is_some() {
                        walk_over = None;
                    } else {
                        let f = 1.0 - k;
                        s.pos[0] += off[0] * f;
                        s.pos[1] += off[1] * f;
                        s.vel[0] -= off[0] / over;
                        s.vel[1] -= off[1] / over;
                    }
                }
                s.vehicle = 0;
                s.seat = 0;
                g.local = PlayerState { time_ms: g.local.time_ms, ..s };
                // Its car is made only once the followed player is well away from that spot: made
                // where they got in, it came up inside their car (2026-12-08). Until then it walks.
                let live = seen.back().map(|x| x.state.pos).unwrap_or(s.pos);
                let clear = ((live[0] - s.pos[0]).powi(2) + (live[1] - s.pos[1]).powi(2)).sqrt() > 12.0;
                let has_car = car.is_some_and(|(cm, r)| m.car.is_some_and(|mc| mc.model == cm) && g.entities.contains_key(&r));
                let want = m.car.filter(|_| has_car || clear);
                match want {
                    Some(Car { model, rot, steering, pedals }) => {
                        let r = match car {
                            Some((cm, r)) if cm == model && g.entities.contains_key(&r) => r,
                            _ => {
                                if let Some((_, old)) = car.take() {
                                    g.entities.remove(&old);
                                }
                                if let Some(old) = left_car.take() {
                                    g.entities.remove(&old);
                                }
                                let r = g.make(EntityKind::Vehicle, model, s.pos, s.heading);
                                car = Some((model, r));
                                r
                            }
                        };
                        g.local_vehicle = Some(r);
                        g.walk(s.pos, s.heading, s.vel);
                        if let Some(v) = g.entities.get_mut(&r) {
                            v.rot = rot;
                            v.steering = steering;
                            v.pedals = pedals;
                            if their_detail.is_some() && v.detail != their_detail {
                                v.detail = their_detail.clone();
                            }
                        }
                    }
                    None => {
                        if let Some((_, old)) = car.take() {
                            g.entities.remove(&old);
                        }
                        g.local_vehicle = None;
                        g.walk(s.pos, s.heading, s.vel);
                    }
                }
            }
            if last_log.elapsed() > Duration::from_secs(10) {
                let rate = received as f32 / last_log.elapsed().as_secs_f32().max(0.001);
                last_log = Instant::now();
                let g = game.borrow();
                received = 0;
                say!(
                    "vimp-ghost: at {:.0} {:.0} {:.0}{}; their updates arrive {:.1}/s; {} moments buffered",
                    g.local.pos[0],
                    g.local.pos[1],
                    g.local.pos[2],
                    if g.local_vehicle.is_some() { ", driving" } else { "" },
                    rate,
                    seen.len()
                );
            }
            aim_and_shoot(&a, &c, &game, &mut bursts, started.elapsed().as_millis() as u64, &mut None);
        }
        sleep_frame(frame);
    }
}

/// `--shoot NAME`: aims at that player (chest high) and fires a burst every `--shoot-every`;
/// with `--hit N` each burst also takes N off their copy here, which this client then reports as
/// its hit (the shooter decides, as a real game would). `seen` remembers whom it last said it aims at.
fn aim_and_shoot(a: &Args, c: &Client, game: &Rc<RefCell<StubGame>>, bursts: &mut Bursts, now_ms: u64, seen: &mut Option<u16>) {
    const PISTOL: u32 = 0x1B06_D571;
    let Some(name) = a.shoot.as_deref() else { return };
    let found = {
        let w = c.world.borrow();
        let me = w.me;
        w.players.iter().find(|(id, p)| **id != me && p.name.eq_ignore_ascii_case(name)).and_then(|(id, p)| p.state.map(|s| (*id, s.pos)))
    };
    let mut g = game.borrow_mut();
    let Some((id, pos)) = found else {
        g.local.flags &= !(vimp_proto::flags::AIMING | vimp_proto::flags::SHOOTING);
        return;
    };
    if a.follow.is_none() && *seen != Some(id) {
        *seen = Some(id);
        say!("vimp-ghost: aiming at {name} [{id}]");
    }
    // Shooting only (not following, replaying or circling): it stands 6 m from them.
    if a.follow.is_none() && a.replay.is_none() && a.circle.is_none() && g.local.pos == [0.0; 3] {
        g.walk([pos[0] + 6.0, pos[1], pos[2]], 0.0, [0.0; 3]);
    }
    let (firing, start) = bursts.at(now_ms);
    let aim = bot::chest(pos);
    g.local.weapon = PISTOL;
    g.local.aim = aim;
    g.local.heading = vimp_client::combat::heading_to(g.local.pos, aim);
    g.local.flags |= vimp_proto::flags::AIMING;
    if firing {
        g.local.flags |= vimp_proto::flags::SHOOTING;
    } else {
        g.local.flags &= !vimp_proto::flags::SHOOTING;
    }
    if start
        && a.hit > 0
        && let Some(copy) = c.remote_peds().into_iter().find(|(p, _)| *p == id).map(|p| p.1)
    {
        g.hurt(copy, i32::from(a.hit), [0, 0]);
    }
}

/// About 60 frames a second, like a game.
fn sleep_frame(frame: Instant) {
    {
        if let Some(rest) = Duration::from_millis(16).checked_sub(frame.elapsed()) {
            std::thread::sleep(rest);
        }
    }
}
