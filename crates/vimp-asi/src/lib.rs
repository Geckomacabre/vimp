//! vimp.asi: the vimp client (and, when you host, the listen server) as a plugin for Larp's
//! Script Hook VI host.
//!
//! It exports both of Larp's plugin entries:
//! - `shvi_plugin_load(const shvi_api*)` (ScriptHook VI SDK ABI 1.x): natives by name, a script
//!   fiber, key events;
//! - `larp_set_host(const LarpApi*)` (version 2 or later): overlay panels for the menu, chat and
//!   NUI-lite pages, input hold while they are open, and `script_call` to create peds, vehicles
//!   and objects (the only safe way on this build).
//!
//! It also exports `vimp_network_entity(lo, hi, kind)` for other plugins (VI Menu): a vehicle or
//! prop they spawned is networked like one vimp made (see [`vimp_network_entity`]).
//!
//! Everything runs on vimp's script fiber, once a frame; keys are queued by the key handler and
//! read there. Every entry from the host catches panics: a vimp bug stops vimp, not the game.

pub mod carlook;
pub mod ffi;
pub mod game;
pub mod host;
pub mod ini;
pub mod look;
mod bag;
mod gadget;
mod gadget_use;
mod hitcheck;
mod pedguard;
mod pads;
mod pending;
mod shoot;
mod vehctl;
mod weapons;

use std::cell::RefCell;
use std::ffi::c_void;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use vimp_client::session::Taken;
use vimp_proto::session::{HostSession, SessionMode};
use vimp_client::{Client, ClientConfig, ClientResources, CombatConfig, MotionConfig, NoClientScripts, PopulationConfig, RemoteMotion, SharedGame, VehicleConfig, WorldConfig, AppearanceConfig};
use vimp_script::NativeTable;

use crate::game::LarpGame;
use crate::host::ListenServer;
use crate::ini::{Ini, vk_of};

/// The protocol as plain text in the built file (`vimp-protocol=N;`): the launcher reads it to
/// check a pack's vimp.asi matches a server without loading the plugin.
#[used]
static PROTOCOL_TAG: [u8; vimp_proto::PROTOCOL_TAG.len()] = tag_bytes(vimp_proto::PROTOCOL_TAG);

const fn tag_bytes<const N: usize>(s: &str) -> [u8; N] {
    let b = s.as_bytes();
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = b[i];
        i += 1;
    }
    out
}

static ANCHOR: u8 = 0;
/// Key changes from the host's handler: (vk, down).
static KEYS: Mutex<Vec<(u32, bool)>> = Mutex::new(Vec::new());
static STARTED: AtomicBool = AtomicBool::new(false);
/// Entities other plugins asked to network (2 cells each), drained by vimp's frame.
static EXTERNAL: Mutex<Vec<([u64; 2], vimp_proto::EntityKind)>> = Mutex::new(Vec::new());
/// Joined and playing (set each frame): `vimp_network_entity` answers 0 otherwise.
static PLAYING: AtomicBool = AtomicBool::new(false);
/// The goodbye to the server for when the game exits (sent from `DllMain`), renewed by the frame.
static PARTING: Mutex<Option<vimp_net::Parting>> = Mutex::new(None);
/// How often the frame renews [`PARTING`] (a reconnect changes the session it names).
const PARTING_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

/// The game is closing (its own quit, the window's X, Alt+F4: the process exits normally): the
/// server is told at once, so the others see this player leave now and not after its 10 s
/// timeout. Nothing else runs here (the loader lock is held): one non-blocking send on a socket
/// that is already open. A killed process (Task Manager) runs nothing, and times out as before.
#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    const DLL_PROCESS_DETACH: u32 = 0;
    if reason == DLL_PROCESS_DETACH {
        let _ = std::panic::catch_unwind(|| {
            // try_lock: a thread the exit stopped may hold it.
            if let Ok(p) = PARTING.try_lock()
                && let Some(p) = p.as_ref()
            {
                p.send();
            }
        });
    }
    1
}

const VK_SHIFT: u32 = 0x10;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;

/// The folder vimp.asi was loaded from.
fn module_dir() -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut *mut c_void) -> i32;
            fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
        }
        const FROM_ADDRESS: u32 = 4;
        const UNCHANGED_REFCOUNT: u32 = 2;
        let mut m = std::ptr::null_mut();
        // SAFETY: looks up the module holding our own static; no reference taken.
        let ok = unsafe { GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, std::ptr::addr_of!(ANCHOR).cast(), &mut m) };
        if ok != 0 {
            let mut buf = vec![0u16; 1024];
            // SAFETY: our module, a buffer of its stated size.
            let n = unsafe { GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) } as usize;
            if n > 0 && n < buf.len() {
                let p = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
                if let Some(d) = p.parent() {
                    return d.to_path_buf();
                }
            }
        }
    }
    PathBuf::from(".")
}

/// Script Hook VI SDK entry: takes the table, registers vimp's script and key handler.
///
/// # Safety
/// `api` is the host's table (or null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shvi_plugin_load(api: *const ffi::Api) -> i32 {
    std::panic::catch_unwind(|| {
        // SAFETY: the host's pointer, null-checked.
        let Some(a) = (unsafe { api.as_ref() }) else { return -1 };
        if a.abi_major != 1 || a.size < ffi::API_MIN_SIZE {
            return -5;
        }
        ffi::set_api(api);
        let anchor = std::ptr::addr_of!(ANCHOR) as *mut c_void;
        // SAFETY: the host's registration calls with our own callbacks.
        unsafe {
            (a.keyboard_register)(Some(on_key), std::ptr::null_mut());
            (a.script_register)(anchor, Some(script), std::ptr::null_mut())
        }
    })
    .unwrap_or(-6)
}

/// Larp's entry: its table of additions (panels, input hold, script calls).
///
/// # Safety
/// `api` is Larp's table (or null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn larp_set_host(api: *const ffi::LarpApi) -> i32 {
    std::panic::catch_unwind(|| {
        // SAFETY: Larp's pointer, null-checked.
        let Some(l) = (unsafe { api.as_ref() }) else { return -1 };
        if l.version < 2 || l.size < ffi::LARP_MIN_SIZE {
            return -5;
        }
        ffi::set_larp(api);
        0
    })
    .unwrap_or(-6)
}

/// For other plugins (VI Menu): networks an entity they made so the other players see it, owned
/// by this player as a vehicle vimp made is. `lo`/`hi` are the entity's two script cells; `kind`
/// 0 is a vehicle, 1 an object (a spawned prop). Returns 1 queued (announced on vimp's next
/// frame), 0 not playing on a server or refused. Callable from any thread.
#[unsafe(no_mangle)]
pub extern "C" fn vimp_network_entity(lo: u64, hi: u64, kind: u32) -> i32 {
    std::panic::catch_unwind(|| {
        let kind = match kind {
            0 => vimp_proto::EntityKind::Vehicle,
            1 => vimp_proto::EntityKind::Object,
            _ => return 0,
        };
        if (lo | hi) == 0 || !PLAYING.load(Ordering::Acquire) {
            return 0;
        }
        // Held only for a push or a take, never across a wait: no fiber can be left holding it.
        match EXTERNAL.lock() {
            Ok(mut q) if q.len() < 64 => {
                q.push(([lo, hi], kind));
                1
            }
            _ => 0,
        }
    })
    .unwrap_or(0)
}

unsafe extern "C" fn on_key(vk: u32, down: i32, _: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if let Ok(mut k) = KEYS.lock()
            && k.len() < 256
        {
            k.push((vk, down != 0));
        }
    });
}

unsafe extern "C" fn script(_: *mut c_void) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let r = std::panic::catch_unwind(run);
    if let Err(e) = r {
        let what = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        ffi::log(&format!("vimp: stopped on an internal error: {what}"));
    }
    // A script function that returns is let go by the host; idle instead, harmlessly.
    loop {
        ffi::wait(60_000);
    }
}

fn load_natives(ini: &Ini, dir: &Path) -> Option<Rc<NativeTable>> {
    let shvi = dir.parent().unwrap_or(dir);
    let names = ini.path("natives", dir, shvi.join("native-names.txt"));
    let text = std::fs::read_to_string(&names).ok()?;
    let mut t = NativeTable::default();
    let n = t.add_names(&text);
    let json = ini.path("natives_json", dir, PathBuf::new());
    let sigs = if json.as_os_str().is_empty() { 0 } else { std::fs::read_to_string(&json).map(|j| t.add_json(&j)).unwrap_or(0) };
    t.add_builtin();
    ffi::log(&format!("vimp: {n} native names for scripts ({sigs} signatures from natives.json)"));
    Some(Rc::new(t))
}

struct App {
    client: Client,
    game: Rc<RefCell<LarpGame>>,
    server: Option<ListenServer>,
    ini: Ini,
    dir: PathBuf,
    shift: bool,
    panics: u32,
    /// Who [`PARTING`] was last taken as, and when.
    parting: (Option<u16>, std::time::Instant),
}

impl App {
    /// Hosts as the launcher's session says (its settings over vimp.ini's `server_*`, over the
    /// listen server.cfg's), and joins the server with this game.
    fn host(&mut self, h: &HostSession) {
        if self.server.is_some() {
            return;
        }
        let port = if h.port != 0 { h.port } else { self.ini.num("port", 30120u16) };
        let cfg = self.ini.path("server_cfg", &self.dir, self.dir.join("vimp-server").join("server.cfg"));
        let rv = Some(self.ini.get("rendezvous").to_string()).filter(|s| !s.is_empty());
        self.client.disconnect("hosting");
        let pick = |own: &str, key: &str| if own.trim().is_empty() { self.ini.get(key).to_string() } else { own.to_string() };
        let listing = vimp_server::Listing {
            name: pick(&h.name, "server_name"),
            description: pick(&h.description, "server_description"),
            tags: pick(&h.tags, "server_tags"),
            gametype: pick(&h.gametype, "server_gametype"),
            icon: pick(&h.icon, "server_icon"),
            banner: pick(&h.banner, "server_banner"),
            max_players: Some(if h.max_players != 0 { h.max_players } else { self.ini.num("server_max_players", 0u16) }).filter(|n| *n != 0),
        };
        let master = host::MasterIni { license_key: vimp_server::master::LicenseKey::new(&pick(&h.license_key, "license_key")), master: pick(&h.master, "master") };
        match ListenServer::start(&cfg, port, rv, h.listed, listing, master, h.password.clone()) {
            Ok(s) => {
                ffi::log(&format!("vimp: hosting on udp port {}", s.addr.port()));
                self.client.hosting = true;
                self.client.cfg.password = h.password.clone();
                self.client.connect(SocketAddr::from(([127, 0, 0, 1], s.addr.port())));
                self.server = Some(s);
            }
            Err(e) => {
                let now = self.client.now_ms();
                self.client.ui.add_chat("vimp", &format!("cannot host: {e}: story mode"), 0xFF8080, now);
                ffi::log(&format!("vimp: cannot host: {e}"));
            }
        }
    }

    fn stop_hosting(&mut self) {
        if let Some(mut s) = self.server.take() {
            self.client.disconnect("stopped hosting");
            s.stop();
            for l in s.log.try_iter() {
                ffi::log(&l);
            }
        }
        self.client.hosting = false;
    }

    /// What the launcher handed this start: join, host, or nothing (story mode).
    fn start_session(&mut self, taken: Taken) {
        match taken {
            Taken::None => ffi::log("vimp: story mode (online play starts from the vimp launcher)"),
            Taken::Refused(why) => {
                ffi::log(&format!("vimp: story mode: the launcher's session was not used: {why}"));
                let now = self.client.now_ms();
                self.client.ui.add_chat("vimp", &format!("story mode: {why}"), 0xFF8080, now);
            }
            Taken::Session(s) => match &s.mode {
                SessionMode::Join { .. } => {
                    ffi::log("vimp: joining (session from the launcher)");
                    vimp_client::session::join(&mut self.client, &s);
                }
                SessionMode::Host(h) => {
                    ffi::log("vimp: hosting (session from the launcher)");
                    self.host(h);
                }
            },
        }
    }

    fn frame(&mut self) {
        let frame_start = std::time::Instant::now();
        let keys = KEYS.lock().map(|mut k| std::mem::take(&mut *k)).unwrap_or_default();
        for (vk, down) in keys {
            if matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT) {
                self.shift = down;
                continue;
            }
            self.client.key(vk, down, self.shift);
        }
        self.game.borrow_mut().pump_spawns();
        let shared = EXTERNAL.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for (e, kind) in shared {
            self.client.network_entity(e, kind);
        }
        let tick_start = std::time::Instant::now();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.client.tick()));
        let tick_took = tick_start.elapsed();
        PLAYING.store(self.client.player_id().is_some(), Ordering::Release);
        let playing = self.client.player_id();
        if playing != self.parting.0 || self.parting.1.elapsed() >= PARTING_EVERY {
            self.parting = (playing, std::time::Instant::now());
            let p = if playing.is_some() { self.client.parting() } else { None };
            if let Ok(mut slot) = PARTING.try_lock() {
                *slot = p;
            }
        }
        if r.is_err() {
            self.panics += 1;
            ffi::log("vimp: internal error in a tick (panic); carrying on");
            if self.panics >= 5 {
                self.panics = 0;
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.client.disconnect("vimp internal error")));
            }
        }
        // Disconnect (menu or /disconnect) while hosting stops the server too: story mode.
        if std::mem::take(&mut self.client.left_session) {
            self.stop_hosting();
        }
        if let Some(s) = &self.server {
            for l in s.log.try_iter() {
                ffi::log(&l);
            }
        }
        // The plugin's own work around the tick (spawns, keys, the listen server's log).
        let outside = frame_start.elapsed().saturating_sub(tick_took);
        self.client.tick_times.outside_us.push(outside.as_micros().min(u128::from(u32::MAX)) as u32);
    }
}

fn run() {
    let dir = module_dir();
    let ini_path = std::env::var_os("VIMP_INI").map(PathBuf::from).unwrap_or_else(|| dir.join("vimp.ini"));
    let ini = Ini::load(&ini_path, &|k| std::env::var(k).ok());
    // Online play starts from the launcher only: its session, taken once (the file is deleted).
    let taken = vimp_client::session::take_from_env(&|k| std::env::var(k).ok(), vimp_client::session::now_s());
    for k in ["join", "host"] {
        if !ini.get(k).is_empty() && ini.get(k) != "0" {
            ffi::log(&format!("vimp: {k}= in vimp.ini (or VIMP_{}) is no longer used: start online play from the vimp launcher", k.to_ascii_uppercase()));
        }
    }
    if !ini.get("public").is_empty() && ini.get("public") != "0" {
        ffi::log("vimp: public= in vimp.ini is no longer used: the launcher's Settings > Your server > Internet list decides");
    }
    ffi::log(&format!("vimp {} (protocol {}): settings {}", env!("CARGO_PKG_VERSION"), vimp_proto::status::protocol_in(&PROTOCOL_TAG).unwrap_or(0), ini_path.display()));
    let natives = load_natives(&ini, &dir);
    let rendezvous = Some(ini.get("rendezvous")).filter(|s| !s.is_empty()).and_then(|s| s.to_socket_addrs().ok()).and_then(|mut a| a.find(SocketAddr::is_ipv4));
    let cfg = ClientConfig {
        name: Some(ini.get("name").to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "player".into()),
        password: ini.get("password").to_string(),
        default_port: ini.num("port", 30120u16),
        send_rate: ini.num("send_rate", 20u32).clamp(5, 60),
        interp_delay_ms: ini.num("interp_delay_ms", 100i64).clamp(0, 1000),
        cache_dir: Some(dir.join(vimp_client::RESOURCE_CACHE_DIR)),
        rendezvous,
        motion: motion_config(&ini),
        combat: combat_config(&ini),
        population: population_config(&ini),
        world: world_config(&ini),
        appearance: appearance_config(&ini),
        coop: coop_config(&ini),
        vehicles: vehicle_config(&ini),
        loadout: loadout_config(&ini),
        point_key: ini::point_key(&ini),
        capture_key: ini::capture_key(&ini),
        capture_dir: Some(capture_dir(&dir)),
        ..Default::default()
    };
    let mut larp = LarpGame::new();
    larp.combat = cfg.combat.combat;
    larp.friendly_fire = cfg.combat.friendly_fire;
    larp.stance = cfg.motion.stance;
    larp.bag_sync = cfg.appearance.enabled && (ini.get("bag_sync").is_empty() || ini.flag("bag_sync"));
    larp.npc_outfits = cfg.appearance.enabled && cfg.population.npc_outfits;
    larp.aim_pose = ini.flag("aim_pose");
    larp.aim_task = ini.get("aim_task").is_empty() || ini.flag("aim_task");
    larp.fire_task = ini.flag("fire_task");
    ffi::log(&format!("vimp: copies aiming: aim_task {}, fire_task {}, aim_pose {}", u8::from(larp.aim_task), u8::from(larp.fire_task), u8::from(larp.aim_pose)));
    larp.car_fitted = ini.flag("car_fitted");
    larp.jack_guard = ini.get("jack_guard").is_empty() || ini.flag("jack_guard");
    larp.npc_scare = ini.get("npc_scare").is_empty() || ini.flag("npc_scare");
    larp.health_guard = ini.get("health_guard").is_empty() || ini.flag("health_guard");
    larp.teleport_wait = ini.get("teleport_wait").is_empty() || ini.flag("teleport_wait");
    larp.npc_down = ini.get("npc_down").is_empty() || ini.flag("npc_down");
    larp.body_weapons = ini.get("body_weapons").is_empty() || ini.flag("body_weapons");
    larp.weapon_hide = ini.flag("weapon_hide");
    larp.gadget_props = ini.get("gadget_props").is_empty() || ini.flag("gadget_props");
    // `rod_rot = x y z`: the fishing rod prop's turn in a copy's hand (degrees).
    let rod: Vec<f32> = ini.get("rod_rot").split_whitespace().filter_map(|v| v.parse().ok()).collect();
    if let ([x, y, z], Ok(mut r)) = (rod.as_slice(), gadget::ROD_ROT.lock()) {
        *r = [*x, *y, *z];
    }
    ffi::log(&format!(
        "vimp: copies' weapons: body_weapons {}, weapon_hide {}, gadget_props {}",
        u8::from(larp.body_weapons),
        u8::from(larp.weapon_hide),
        u8::from(larp.gadget_props)
    ));
    match pads::Pads::parse(ini.get("pad")) {
        Some(p) => ffi::log(&format!("vimp: {}", pads::install(p))),
        None => ffi::log(&format!("vimp: pad = {:?}: not all, none or 1-4; every controller works", ini.get("pad"))),
    }
    // Kept while the worn clothes list is read the first time: found at the next start, that
    // read stopped the game, and it is not tried again (see look.rs).
    larp.look_marker = Some(dir.join("vimp-look-check.tmp"));
    let game = Rc::new(RefCell::new(larp));
    let shared: SharedGame = game.clone();
    let mut client = Client::new(cfg, shared.clone(), Box::new(NoClientScripts));
    client.set_scripts(Box::new(ClientResources::new(client.world.clone(), shared, natives)));
    if let Some(k) = vk_of(ini.get("menu_key")) {
        client.ui.open_key = k;
    }
    if let Some(k) = vk_of(ini.get("chat_key")) {
        client.ui.chat_key = k;
    }
    client.ui.streamer = ini.flag("streamer_mode");
    if ffi::larp().is_none() {
        ffi::log("vimp: Larp's plugin table (larp_set_host) is missing: no menu, and remote players cannot be spawned");
    }
    let mut app = App { client, game, server: None, ini, dir, shift: false, panics: 0, parting: (None, std::time::Instant::now()) };
    app.start_session(taken);
    ffi::log(&format!("vimp: ready (online: {} opens the menu, {} chat)", app.ini.get("menu_key"), app.ini.get("chat_key")));
    loop {
        app.frame();
        ffi::wait(0);
    }
}

/// Remote motion settings from vimp.ini; a missing key keeps the default (the new behaviour),
/// so an old vimp.ini gets it too.
fn motion_config(ini: &Ini) -> MotionConfig {
    let d = MotionConfig::default();
    let on = |k: &str, def: bool| if ini.get(k).is_empty() { def } else { ini.flag(k) };
    MotionConfig {
        remote_motion: RemoteMotion::parse(ini.get("remote_motion")),
        task_interval_ms: ini.num("task_interval_ms", d.task_interval_ms).clamp(50, 2000),
        ped_snap: ini.num("ped_snap", d.ped_snap).clamp(0.5, 100.0),
        jumps: on("jumps", d.jumps),
        stance: on("stance_sync", d.stance),
        jump_vz: ini.num("jump_vz", d.jump_vz).clamp(0.5, 20.0),
        // vehicle_motion = blend (default) | place | steer. The older vehicle_smoothing key is no
        // longer read: its template wrote 1 (steer), which left cars teleporting every few metres
        // under Larp when plugins ran ~5 times a second.
        vehicle_blend: !matches!(ini.get("vehicle_motion").trim().to_ascii_lowercase().as_str(), "place" | "steer"),
        vehicle_smoothing: ini.get("vehicle_motion").trim().eq_ignore_ascii_case("steer"),
        vehicle_snap: ini.num("vehicle_snap", d.vehicle_snap).clamp(0.5, 100.0),
        vehicle_tilt: on("vehicle_tilt", d.vehicle_tilt),
        vehicle_air_hold: on("vehicle_air_hold", d.vehicle_air_hold),
        vehicle_steer: on("vehicle_steer", d.vehicle_steer),
        vehicle_turn: ini.num("vehicle_turn", d.vehicle_turn).clamp(0.01, 1.0),
        adaptive_delay: on("adaptive_delay", d.adaptive_delay),
        ..d
    }
}

/// Combat settings from vimp.ini (missing keys: on).
fn combat_config(ini: &Ini) -> CombatConfig {
    let d = CombatConfig::default();
    let on = |k: &str, def: bool| if ini.get(k).is_empty() { def } else { ini.flag(k) };
    CombatConfig {
        combat: on("combat", d.combat),
        friendly_fire: on("friendly_fire", d.friendly_fire),
        max_shots_per_s: ini.num("max_shots_per_s", d.max_shots_per_s).clamp(1, 60),
        ..d
    }
}

/// Population settings from vimp.ini. Off unless `shared_population = 1`: an older vimp.ini says
/// `population = 1` (that key is no longer read), and its `population_radius/peds/vehicles` were
/// for the earlier design, so the shared area has keys of its own.
/// Where bug-report captures go: the pack's logs folder (`home\logs`, beside the plugin's `shvi\scripts`),
/// so the Send-Logs script takes them along; else a `vimp-captures` folder beside vimp.ini.
fn capture_dir(dir: &Path) -> PathBuf {
    let logs = dir.parent().and_then(Path::parent).map(|p| p.join("home").join("logs"));
    logs.filter(|l| l.is_dir()).unwrap_or_else(|| dir.join("vimp-captures"))
}

fn population_config(ini: &Ini) -> PopulationConfig {
    let d = PopulationConfig::default();
    let on = |k: &str, def: bool| if ini.get(k).is_empty() { def } else { ini.flag(k) };
    PopulationConfig {
        enabled: on("shared_population", d.enabled),
        radius: ini.num("shared_population_radius", d.radius).clamp(20.0, 200.0),
        max_peds: ini.num("shared_population_peds", d.max_peds).clamp(0, 32),
        max_vehicles: ini.num("shared_population_vehicles", d.max_vehicles).clamp(0, 32),
        cleanup: on("population_cleanup", d.cleanup),
        police: on("police_sync", d.police),
        npc_outfits: on("npc_outfits", d.npc_outfits),
        priority: ini.num("population_priority", d.priority),
        cull_range: ini.num("cull_range", d.cull_range).clamp(0.0, 5000.0),
        ..d
    }
}

/// Time and weather sync from vimp.ini (a missing key: on).
fn world_config(ini: &Ini) -> WorldConfig {
    let d = WorldConfig::default();
    WorldConfig { enabled: if ini.get("world_sync").is_empty() { d.enabled } else { ini.flag("world_sync") } }
}

/// Loadout sync from vimp.ini (a missing key: on).
fn loadout_config(ini: &Ini) -> vimp_client::LoadoutConfig {
    let d = vimp_client::LoadoutConfig::default();
    vimp_client::LoadoutConfig { enabled: if ini.get("share_loadout").is_empty() { d.enabled } else { ini.flag("share_loadout") }, ..d }
}

/// Appearance sync from vimp.ini (a missing key: on, every second).
fn appearance_config(ini: &Ini) -> AppearanceConfig {
    let d = AppearanceConfig::default();
    AppearanceConfig {
        enabled: if ini.get("appearance").is_empty() { d.enabled } else { ini.flag("appearance") },
        interval_ms: ini.num("appearance_interval_ms", d.interval_ms).clamp(250, 10_000),
    }
}

/// Co-op settings from vimp.ini (a missing key keeps the default: compass on, the rest off).
fn coop_config(ini: &Ini) -> vimp_client::CoopConfig {
    let d = vimp_client::CoopConfig::default();
    let on = |k: &str, def: bool| if ini.get(k).is_empty() { def } else { ini.flag(k) };
    vimp_client::CoopConfig {
        compass: on("compass", d.compass),
        friend_blips: on("friend_blips", d.friend_blips),
        shared_wanted: on("shared_wanted", d.shared_wanted),
        share_props: on("share_props", d.share_props),
        story: on("story_coop", d.story),
    }
}

/// Vehicle detail sync from vimp.ini (a missing key: on).
fn vehicle_config(ini: &Ini) -> VehicleConfig {
    let d = VehicleConfig::default();
    VehicleConfig { enabled: if ini.get("vehicle_details").is_empty() { d.enabled } else { ini.flag("vehicle_details") }, ..d }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vehicle_settings() {
        let d = VehicleConfig::default();
        assert_eq!(vehicle_config(&Ini::parse(ini::TEMPLATE)), d);
        assert_eq!(vehicle_config(&Ini::parse("")), d, "an old vimp.ini gets vehicle details on");
        assert!(!vehicle_config(&Ini::parse("vehicle_details = 0\n")).enabled);
    }

    #[test]
    fn population_settings() {
        let d = PopulationConfig::default();
        assert_eq!(population_config(&Ini::parse(ini::TEMPLATE)), d);
        assert_eq!(population_config(&Ini::parse("")), d);
        assert!(!d.enabled, "off by default");
        // An older vimp.ini: population = 1 and its old sizes no longer turn it on or size it.
        assert_eq!(population_config(&Ini::parse("population = 1
population_radius = 110
population_peds = 20
")), d);
        let p = population_config(&Ini::parse("shared_population = 1
population_priority = 3
shared_population_peds = 5
shared_population_radius = 60
"));
        assert!(p.enabled);
        assert_eq!((p.priority, p.max_peds, p.max_vehicles, p.radius), (3, 5, 12, 60.0));
    }

    #[test]
    fn combat_settings() {
        let d = CombatConfig::default();
        assert_eq!(combat_config(&Ini::parse(ini::TEMPLATE)), d);
        assert_eq!(combat_config(&Ini::parse("")), d, "an old vimp.ini gets combat on");
        let c = combat_config(&Ini::parse("combat = 0
friendly_fire = 0
"));
        assert!(!c.combat && !c.friendly_fire);
    }

    #[test]
    fn appearance_settings() {
        let d = AppearanceConfig::default();
        assert_eq!(appearance_config(&Ini::parse(ini::TEMPLATE)), d);
        assert_eq!(coop_config(&Ini::parse(ini::TEMPLATE)), vimp_client::CoopConfig::default(), "the template says the defaults");
        assert_eq!(coop_config(&Ini::parse("")), vimp_client::CoopConfig::default());
        assert!(coop_config(&Ini::parse("share_props = 1
story_coop = 1
")).share_props);
        assert_eq!(appearance_config(&Ini::parse("")), d);
        let a = appearance_config(&Ini::parse("appearance = 0
appearance_interval_ms = 5
"));
        assert!(!a.enabled);
        assert_eq!(a.interval_ms, 250, "clamped");
    }

    #[test]
    fn world_settings() {
        let d = WorldConfig::default();
        assert_eq!(world_config(&Ini::parse(ini::TEMPLATE)), d);
        assert_eq!(world_config(&Ini::parse("")), d, "an old vimp.ini gets the sync on");
        assert!(!world_config(&Ini::parse("world_sync = 0
")).enabled);
    }

    #[test]
    fn motion_settings() {
        let d = MotionConfig::default();
        assert_eq!(motion_config(&Ini::parse(ini::TEMPLATE)), d, "the template is the default");
        assert_eq!(motion_config(&Ini::parse("")), d, "an old vimp.ini gets the new behaviour");
        let m = motion_config(&Ini::parse("remote_motion = place\njumps = 0\nvehicle_smoothing = 0\nvehicle_tilt=0\nped_snap = 5\n"));
        assert_eq!(m.remote_motion, RemoteMotion::Place);
        assert!(!m.jumps && !m.vehicle_smoothing && !m.vehicle_tilt);
        assert_eq!(m.ped_snap, 5.0);
    }
}
