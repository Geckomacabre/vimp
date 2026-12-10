//! `vimp.ini` (next to vimp.asi, or `VIMP_INI`), every key overridable by an environment
//! variable `VIMP_<KEY>` (`VIMP_NAME=Bob`, `VIMP_PORT=30121`): two Larp instances on
//! one PC can then differ without two ini files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const TEMPLATE: &str = "; vimp settings. Every key can be overridden with an environment variable VIMP_<KEY>.
[vimp]
; Your name in the session.
name = player
; The password of the server you join (if it has one).
password =
; The UDP port your game hosts on when the launcher's Host a server has none.
port = 30120
; Online play (joining or hosting) starts from the vimp launcher only: it hands the game a
; one-time session. join= and host= are no longer read; without a session the game is story mode.
; A rendezvous service (host:port) for room codes and hole punching. Empty: none.
rendezvous =
; Whether a hosted server is on the internet list is the launcher's choice (Settings > Your
; server > Internet list); it needs license_key for the master list or rendezvous for the
; rendezvous service's list.
; Hosting: your listing key for the master list (as FiveM's sv_licenseKey; see the README's
; Host a public server), used when the launcher has none. Keep it secret. Empty: the listen
; server.cfg's.
license_key =
; Another master list (https). Empty: vimp's.
master =
; Hosting: what the server browser shows about your server when the launcher's Your server
; leaves it empty. Empty: the listen server's
; server.cfg's (sv_hostname, sv_projectDesc, sets tags, sets gametype, sv_icon, sets
; banner_detail, sv_maxclients). Tags are comma separated; icon and banner are https addresses of
; PNG images; server_max_players 0 keeps server.cfg's.
server_name =
server_description =
server_tags =
server_gametype =
server_icon =
server_banner =
server_max_players = 0
; Streamer mode (1): IP addresses in chat are hidden too (the online menu never shows one).
streamer_mode = 0
; Keys (VK names: F1..F12, or a letter).
menu_key = F7
chat_key = T
; Point (as FiveM's B): hold it on foot and your character points; the others see it too.
; Empty: off.
point_key = B
; Bug-report capture: saves what your game knows about every player and the nearest NPCs and
; cars to a file in the logs folder (send it with Send-Logs). Empty: off.
capture_key = F9
; Others' copies aiming raise their weapon (or binoculars, flashlight) at where their player
; aims, with the game's own weapon task, and their shots leave the weapon's muzzle (1; not yet
; seen working here; 0: they only face where they aim).
aim_task = 1
; A copy's shot fired by the game's weapon task with the copy's own weapon (recoil, flash) in
; place of vimp's bullet (1). Off by default (0): those bullets are real in your game and can
; hurt on top of the hit the shooter reports.
fire_task = 0
; With aim_task = 0: others' copies aiming take the go-to-while-aiming stance (1; not yet seen
; working, off by default).
aim_pose = 0
; Send your car's full list of fitted items (1). Off by default: reading it takes the game's
; script lock and froze the game for 0.5-1 s every 3 s while driving (2026-12-09). Paint and
; livery are synced without it.
car_fitted = 0
; Getting into a seat another player's copy sits in puts you in a free passenger seat instead of
; pulling the copy out, once a getting-in (0: off; not yet seen working here).
jack_guard = 1
; Pedestrians near another player's gunfire run from it, as from yours (0: off; not yet seen
; working here).
npc_scare = 1
; A far ped's health is left alone when the game has no health part for it (a crash otherwise; 0:
; off; not yet seen working here: if hits on people stop landing, set 0 and say so).
health_guard = 1
; /tp and /summon across the map hold you where you land until the ground has loaded (0: off;
; not yet seen working here).
teleport_wait = 1
; Shared people knocked over or lying wounded go down on the other screens too (0: off; not yet
; seen working here).
npc_down = 1
; Two games on one PC (tools\two-games.ps1 sets it): the controllers this game reads. Empty or
; all: every pad; none: mouse and keyboard only; 1..4: only that controller.
pad =
; The listen server's server.cfg (its resources are in the folder beside it, resources/).
; Empty: vimp-server\\server.cfg beside vimp.asi.
server_cfg =
; Native names for scripts (native-names.txt); empty: the Script Hook VI folder's.
natives =
; Optional NativeDB natives.json for argument layouts.
natives_json =
; Remote players are shown this far in the past (ms), for smooth movement.
interp_delay_ms = 100
; Updates sent per second, on a fixed schedule (a game slower than this sends every frame).
send_rate = 20
; How other players on foot are shown: tasks (walk/run/sprint animations by the game) or
; place (their position set every frame: vimp's first behaviour, gliding).
remote_motion = tasks
; tasks: re-task this often (ms), teleport when this far off (m).
task_interval_ms = 150
ped_snap = 3.0
; Jumps: sent when you rise faster than jump_vz m/s on foot, replayed as a jump (1) or not (0).
jumps = 1
jump_vz = 2.5
; Stance and falls (testing, both players need it): send your crouch and falls, and make others'
; copies crouch, fall when their player falls and get up when they do (1), or not (0).
stance_sync = 0
; Cars others drive: blend (their driver's velocity plus a gradual correction toward where they
; should be, as the game's own network blender does), place (put where their driver's updates
; say, every tick) or steer (an older velocity mode).
vehicle_motion = blend
; Teleport a car when this far off (m); follow its pitch and roll (1) or yaw only (0).
vehicle_snap = 4.0
vehicle_tilt = 1
; Another player's helicopter or plane in the air: its copy holds the height its owner's updates
; give it (gravity off up there) instead of dropping between updates and being put back (1).
vehicle_air_hold = 1
; Rotation catch-up per 1/60 s (0..1; the same at any frame rate); turn a car's wheels to its
; turn rate (1).
vehicle_turn = 0.25
vehicle_steer = 1
; Show others further in the past when their updates come slowly (a 15 fps PC), so they are
; interpolated instead of guessed (1), or always interp_delay_ms (0).
adaptive_delay = 1
; Combat: other players' weapons, aiming and shots are shown (1) or not (0).
combat = 1
; Hurting other players and their cars/peds: your hits are sent to their owner (1) or not (0).
; The host's server.cfg can turn it off for everyone (sv_friendlyFire 0).
friendly_fire = 1
; Most of your shots sent a second.
max_shots_per_s = 20
; Shared NPCs and traffic (testing; off by default): with another player within 85 m who has it
; on too, one game's ambient peds and cars around the two of you are shown in both games (1), or
; each game keeps its own (0). Both players need it on.
shared_population = 0
; Who runs it: the highest population_priority (1..255), then the lowest player id (usually the
; one hosting). Give the faster PC a higher number.
population_priority = 1
; The shared area around the point halfway between you (m), and at most this many cars and
; peds (a shared car's driver is one of the peds).
shared_population_radius = 85
shared_population_vehicles = 12
shared_population_peds = 12
; Showing another player's population: remove your game's own ambient peds and cars in the
; shared area (1).
population_cleanup = 1
; Police with shared NPCs (1): the host's police go after a wanted friend too, officers' shots
; show in both games, and a friend standing near a wanted host isn't given stars of their own.
police_sync = 1
; Shared NPCs look as in the host's game (1): each is dressed from the outfit the host's game
; dressed it from.
npc_outfits = 1
; Others' cars, peds and objects further than this are not made in your game (m; 0: all).
cull_range = 400
; Time and weather sync: your game shows the server's clock and weather (1), and may be the one
; others follow (the host's server.cfg picks: sv_worldSync host|server|off), or keeps its own (0).
world_sync = 1
; Appearance sync: others see your clothes and hair on your ped, and you theirs (1), or the
; model's default look (0). Your worn items are read this often (ms).
appearance = 1
appearance_interval_ms = 1000
; Bags: a bag another player carries (the stash bag) is put on their ped here too, not only its
; strap (1), or not (0).
bag_sync = 1
; Loadout sync: others' copies of you carry every weapon you carry, and yours theirs (1), or
; only the weapon in hand (0).
share_loadout = 1
; Others' copies show the weapons they carry on their body (holsters and back), as the story's
; partner does (1), or leave that to the game (0). Not yet seen working here.
body_weapons = 1
; A copy whose player put the weapon away also hides the weapon in its hand (1), if the game's
; own holster leaves it out (off by default: 0; not yet seen working here).
weapon_hide = 0
; Gadgets: a copy whose player holds the fishing rod, binoculars or flashlight shows it in its
; right hand as a prop (1), or holds nothing (0). The game will not give these to a copy.
gadget_props = 1
; Vehicle details: others' cars show their looks (paint, neon, tint, styling), lock, broken
; windows, open and broken doors, burst tyres and body/engine health as their owner's game does
; (1), or as made (0).
vehicle_details = 1
; Co-op. compass: the others' name, distance, direction and wanted level above the chat (1).
; friend_blips: a map blip on each other player (testing: 0). shared_wanted: when another
; player who was wanted loses the police, your wanted level is cleared too (testing: 0).
; share_props: props you spawn (a trainer's prop spawner) are shown to everyone (testing, it
; looks through the game's objects every few seconds: 0). story_coop: your mission, stage and
; objective are sent, the others' shown, cutscene skip votes counted (testing: 0; this build
; cannot read missions or cutscenes yet).
compass = 1
friend_blips = 0
shared_wanted = 0
share_props = 0
story_coop = 0
";

#[derive(Debug, Clone, Default)]
pub struct Ini {
    pub values: BTreeMap<String, String>,
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        let mut values = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let v = v.split(" ;").next().unwrap_or("").trim();
                values.insert(k.trim().to_ascii_lowercase(), v.trim_matches('"').to_string());
            }
        }
        Self { values }
    }

    /// The file (made from the template if missing), then the environment over it.
    pub fn load(path: &Path, env: &dyn Fn(&str) -> Option<String>) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => {
                let _ = std::fs::write(path, TEMPLATE);
                TEMPLATE.to_string()
            }
        };
        let mut ini = Self::parse(&text);
        let keys: Vec<String> = Self::parse(TEMPLATE).values.keys().cloned().collect();
        for k in keys {
            if let Some(v) = env(&format!("VIMP_{}", k.to_ascii_uppercase())) {
                ini.values.insert(k, v);
            }
        }
        ini
    }

    pub fn get(&self, key: &str) -> &str {
        self.values.get(key).map_or("", String::as_str)
    }

    pub fn num<T: std::str::FromStr>(&self, key: &str, default: T) -> T {
        self.get(key).parse().unwrap_or(default)
    }

    pub fn flag(&self, key: &str) -> bool {
        matches!(self.get(key).to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
    }

    pub fn path(&self, key: &str, base: &Path, default: PathBuf) -> PathBuf {
        match self.get(key) {
            "" => default,
            p if Path::new(p).is_absolute() => PathBuf::from(p),
            p => base.join(p),
        }
    }
}

/// The point key: `point_key` (empty or unknown: off); an older vimp.ini without the key gets B.
pub fn point_key(ini: &Ini) -> u32 {
    match ini.values.get("point_key") {
        None => 0x42,
        Some(v) => vk_of(v).unwrap_or(0),
    }
}

/// The bug-report capture key (F9 when not set; empty: off).
pub fn capture_key(ini: &Ini) -> u32 {
    match ini.values.get("capture_key") {
        None => vimp_client::capture::DEFAULT_KEY,
        Some(v) => vk_of(v).unwrap_or(0),
    }
}

/// A key name (`F7`, `T`, `0x76`) as a VK code.
pub fn vk_of(name: &str) -> Option<u32> {
    let n = name.trim().to_ascii_uppercase();
    if let Some(h) = n.strip_prefix("0X") {
        return u32::from_str_radix(h, 16).ok();
    }
    if let Some(f) = n.strip_prefix('F')
        && let Ok(i) = f.parse::<u32>()
        && (1..=24).contains(&i)
    {
        return Some(0x70 + i - 1);
    }
    let mut c = n.chars();
    match (c.next(), c.next()) {
        (Some(ch), None) if ch.is_ascii_alphanumeric() => Some(ch as u32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_and_env() {
        let ini = Ini::parse(TEMPLATE);
        assert_eq!(ini.get("name"), "player");
        assert_eq!(ini.num("port", 0u16), 30120);
        assert_eq!(ini.get("join"), "");
        let dir = std::env::temp_dir().join(format!("vimp-ini-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("vimp.ini");
        std::fs::write(&p, "[vimp]\nname = Ann ; me\nport=30121\n").unwrap();
        let ini = Ini::load(&p, &|k| match k {
            "VIMP_PORT" => Some("30199".to_string()),
            "VIMP_JOIN" => Some("203.0.113.5:30120".to_string()),
            "VIMP_HOST" => Some("1".to_string()),
            _ => None,
        });
        assert_eq!(ini.get("name"), "Ann");
        assert_eq!(ini.num("port", 0u16), 30199, "the environment wins");
        assert_eq!((ini.get("join"), ini.get("host")), ("", ""), "VIMP_JOIN / VIMP_HOST no longer start a session");
        std::fs::remove_file(&p).unwrap();
        let made = Ini::load(&p, &|_| None);
        assert_eq!(made.get("menu_key"), "F7");
        assert!(p.is_file(), "a missing ini is written from the template");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(vk_of("F7"), Some(0x76));
        assert_eq!(vk_of("t"), Some(0x54));
        assert_eq!(vk_of("0x77"), Some(0x77));
        assert_eq!(vk_of("F99"), None);
    }

    #[test]
    fn point_key_and_loadout() {
        let t = Ini::parse(TEMPLATE);
        assert_eq!(point_key(&t), 0x42, "B");
        assert_eq!(capture_key(&t), 0x78, "F9");
        assert_eq!(capture_key(&Ini::parse("name = Ann\n")), 0x78, "not set: F9");
        assert_eq!(capture_key(&Ini::parse("capture_key =\n")), 0, "empty: off");
        assert!(t.flag("share_loadout"));
        assert!(t.flag("body_weapons") && !t.flag("weapon_hide"), "body points on, hand hiding off");
        assert!(t.flag("gadget_props"), "gadget props on");
        assert!(t.flag("aim_task") && !t.flag("fire_task") && !t.flag("aim_pose"), "the weapon task aims; vimp's bullet fires");
        assert_eq!(point_key(&Ini::parse("point_key =
")), 0, "empty: off");
        assert_eq!(point_key(&Ini::parse("point_key = G
")), 0x47);
        assert_eq!(point_key(&Ini::parse("name = Ann
")), 0x42, "an older vimp.ini points with B");
    }
}
