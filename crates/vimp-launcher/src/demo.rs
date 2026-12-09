//! `vimp-launcher --demo`: invented servers for looking at the window without a pack, a network
//! or a game. Addresses are from the documentation ranges (RFC 5737); nothing is ever asked or
//! joined in demo mode.

use vimp_proto::PROTOCOL_VERSION;

use crate::list::{Row, State};

struct S {
    name: &'static str,
    key: &'static str,
    clients: u16,
    max: u16,
    ping: Option<u32>,
    lock: bool,
    tags: &'static str,
    desc: &'static str,
    mode: &'static str,
    lan: bool,
}

const SERVERS: &[S] = &[
    S { name: "^5Vice^7 Nights ^9| ^6Freeroam + Races", key: "K7Q2MZ", clients: 47, max: 64, ping: Some(38), lock: false, tags: "freeroam, racing, eu", desc: "Neon nights on Ocean Drive. Street races every hour, drift meets on weekends, no griefing.", mode: "Freeroam", lan: false },
    S { name: "Leonida Roleplay ^3[Whitelisted]", key: "R2D8XA", clients: 112, max: 128, ping: Some(54), lock: true, tags: "roleplay, serious, economy", desc: "Serious roleplay with jobs, housing and a player economy. Apply on our site before you join.", mode: "Roleplay", lan: false },
    S { name: "^1Port Gellhorn^7 Drift Club", key: "D9F3KM", clients: 18, max: 32, ping: Some(71), lock: false, tags: "drift, cars, chill", desc: "Tandem runs at the docks. Bring your own tune.", mode: "Drift", lan: false },
    S { name: "Keys Coop Heists", key: "H3E1ST", clients: 6, max: 8, ping: Some(92), lock: false, tags: "coop, heists, pve", desc: "Four-player crews against the city. Voice chat recommended.", mode: "Coop", lan: false },
    S { name: "^4Grassrivers^7 Survival", key: "G8RV55", clients: 0, max: 24, ping: Some(140), lock: false, tags: "survival, hardcore", desc: "Swamp survival. Gators bite.", mode: "Survival", lan: false },
    S { name: "Kelly County Off-Road", key: "0FF4RD", clients: 9, max: 16, ping: Some(168), lock: false, tags: "offroad, trucks", desc: "Mud, trucks and a long way from the city.", mode: "Off-road", lan: false },
    S { name: "^2Mount Kalaga^7 Hunting Lodge", key: "HNT9K2", clients: 3, max: 12, ping: Some(210), lock: true, tags: "hunting, friends", desc: "A small server for friends of the lodge.", mode: "Hunting", lan: false },
    S { name: "Ambrosia Stunt Park", key: "STN7P0", clients: 24, max: 24, ping: Some(45), lock: false, tags: "stunts, parkour, eu", desc: "Ramps, loops and a leaderboard. Full most evenings.", mode: "Stunts", lan: false },
    S { name: "^6Vice City^7 Racing League", key: "RCE2GG", clients: 31, max: 48, ping: Some(88), lock: false, tags: "racing, league, us", desc: "Weekly championships with points. Practice server open all week.", mode: "Racing", lan: false },
    S { name: "Old Build Test Server", key: "0DBX1D", clients: 2, max: 8, ping: Some(260), lock: false, tags: "testing", desc: "Still on an older pack.", mode: "Testing", lan: false },
    S { name: "Sunny Isles Beach Party", key: "BCH5NN", clients: 12, max: 40, ping: Some(66), lock: false, tags: "chill, social, music", desc: "Jet skis, boats and a beach full of people.", mode: "Social", lan: false },
    S { name: "Late Night Cruise ^3(Asia)", key: "CRZ1SE", clients: 7, max: 32, ping: Some(320), lock: false, tags: "cruise, cars, asia", desc: "Slow cruises, car photos, no racing.", mode: "Cruise", lan: false },
    S { name: "Living Room Host", key: "192.0.2.10:30120", clients: 2, max: 8, ping: Some(2), lock: false, tags: "", desc: "", mode: "", lan: true },
    S { name: "Basement Server", key: "192.0.2.24:30121", clients: 0, max: 4, ping: Some(3), lock: true, tags: "", desc: "", mode: "", lan: true },
    S { name: "Weekend Crew", key: "203.0.113.40:30120", clients: 0, max: 0, ping: None, lock: false, tags: "", desc: "", mode: "", lan: false },
];

const NAMES: &[&str] = &["Lucia", "Jason", "NeonRider", "Cal", "Brooke", "DriftKing", "Sam", "OceanDr", "Mara", "Theo", "Jules", "Kai", "Reese", "Nova", "Ash", "Dee"];
const MODS: &[&str] = &["chat", "spawnmanager", "mapmanager", "playernames", "races", "garage", "phone", "jobs", "housing", "hud"];

/// The demo's rows; the first few are also the demo's favourites and history.
pub fn rows() -> Vec<Row> {
    SERVERS
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let room = !s.key.contains(':');
            let address = if room { format!("{}  203.0.113.{}:30120", s.key, 10 + i) } else { s.key.to_string() };
            let shown = usize::from(s.clients).min(14);
            Row {
                key: s.key.into(),
                name: s.name.into(),
                address,
                state: Some(if s.ping.is_some() { State::Up } else { State::NoAnswer("no answer".into()) }),
                clients: s.clients,
                max_clients: s.max,
                ping_ms: s.ping,
                password: s.ping.map(|_| s.lock),
                protocol: s.ping.map(|_| if s.name.starts_with("Old Build") { PROTOCOL_VERSION - 1 } else { PROTOCOL_VERSION }),
                version: "0.1.0".into(),
                favourite: matches!(i, 0 | 3 | 12),
                lan: s.lan,
                public: room,
                description: s.desc.into(),
                tags: vimp_proto::status::parse_tags(s.tags),
                gametype: s.mode.into(),
                icon: String::new(),
                banner: String::new(),
                players: (0..shown).map(|k| NAMES[(i * 5 + k) % NAMES.len()].to_string()).collect(),
                mods: if s.ping.is_some() { MODS.iter().take(4 + i % 6).map(|m| m.to_string()).collect() } else { Vec::new() },
            }
        })
        .collect()
}

/// The demo's history (recently joined keys).
pub fn recent() -> Vec<&'static str> {
    vec!["D9F3KM", "K7Q2MZ", "192.0.2.10:30120", "203.0.113.40:30120"]
}
