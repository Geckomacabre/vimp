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
    S { name: "^5Ocean Drive^7 Taxi Co.", key: "TX1C0D", clients: 21, max: 48, ping: Some(62), lock: false, tags: "jobs, roleplay, chill", desc: "Drive fares across Vice City. Tips, ranks and a company garage.", mode: "Jobs", lan: false },
    S { name: "Little Haiti Street League", key: "BSK7LH", clients: 14, max: 32, ping: Some(77), lock: false, tags: "sports, social", desc: "Pickup games every night on the public courts.", mode: "Social", lan: false },
    S { name: "^1Wanted^7 Cops and Crooks", key: "C0PS4R", clients: 58, max: 96, ping: Some(49), lock: false, tags: "pvp, police, racing", desc: "One team runs, one team chases. Pursuits across the whole state.", mode: "PvP", lan: false },
    S { name: "Starfish Island Yacht Club", key: "YCHT22", clients: 4, max: 16, ping: Some(103), lock: true, tags: "boats, chill, friends", desc: "Members only. Sunset cruises on Fridays.", mode: "Cruise", lan: false },
    S { name: "^3Gold Coast^7 Car Meet", key: "M33TGC", clients: 39, max: 64, ping: Some(58), lock: false, tags: "cars, cruise, photos", desc: "Bring your best build. Judged meets every Saturday.", mode: "Car meet", lan: false },
    S { name: "Swamp Run Airboat Races", key: "A1RB0T", clients: 11, max: 24, ping: Some(124), lock: false, tags: "racing, boats", desc: "Airboats through the grass. Watch for gators.", mode: "Racing", lan: false },
    S { name: "Vice City ^6Nightlife", key: "NGHT1F", clients: 67, max: 128, ping: Some(41), lock: false, tags: "roleplay, social, music", desc: "Clubs, DJs and the after party. Roleplay light, music heavy.", mode: "Roleplay", lan: false },
    S { name: "Port Gellhorn Freight", key: "FR8PG1", clients: 8, max: 32, ping: Some(151), lock: false, tags: "trucks, jobs", desc: "Haul containers from the docks to the keys.", mode: "Jobs", lan: false },
    S { name: "^4Keys^7 Fishing Charters", key: "F1SHK3", clients: 5, max: 12, ping: Some(97), lock: false, tags: "fishing, boats, chill", desc: "Deep sea trips, tall tales and a leaderboard for the biggest catch.", mode: "Fishing", lan: false },
    S { name: "Leonida Survival Crew", key: "SRVL9C", clients: 26, max: 40, ping: Some(83), lock: false, tags: "survival, coop, pve", desc: "Build a camp, scavenge the swamp, last the week.", mode: "Survival", lan: false },
    S { name: "Hialeah Drag Strip", key: "DRG4HS", clients: 16, max: 24, ping: Some(69), lock: false, tags: "racing, cars", desc: "Quarter mile, Christmas tree start, slip times on the board.", mode: "Racing", lan: false },
    S { name: "Mainland Parkour", key: "PRK0UR", clients: 9, max: 32, ping: Some(116), lock: false, tags: "parkour, stunts", desc: "Rooftop routes across the city with ghost replays.", mode: "Parkour", lan: false },
    S { name: "^2Everglades^7 Hunting Party", key: "HNTEVG", clients: 12, max: 20, ping: Some(132), lock: false, tags: "hunting, coop", desc: "Group hunts with a shared lodge and trophies.", mode: "Hunting", lan: false },
    S { name: "Beachfront Roleplay ^9(new)", key: "BCHRP1", clients: 33, max: 64, ping: Some(57), lock: false, tags: "roleplay, economy, eu", desc: "Fresh start: jobs, houses and a small player-run economy.", mode: "Roleplay", lan: false },
    S { name: "Living Room Host", key: "203.0.113.60:30120", clients: 2, max: 8, ping: Some(2), lock: false, tags: "", desc: "", mode: "", lan: true },
    S { name: "Basement Server", key: "203.0.113.61:30121", clients: 0, max: 4, ping: Some(3), lock: true, tags: "", desc: "", mode: "", lan: true },
    S { name: "Weekend Crew", key: "203.0.113.40:30120", clients: 0, max: 0, ping: None, lock: false, tags: "", desc: "", mode: "", lan: false },
];

const NAMES: &[&str] = &[
    "Lucia", "Jason", "NeonRider", "Cal", "Brooke", "DriftKing", "Sam", "OceanDr", "Mara", "Theo", "Jules", "Kai", "Reese", "Nova", "Ash", "Dee", "Rio", "Marlo",
    "SunsetSam", "Coral", "Vex", "Biscayne", "Indy", "Rafa", "Tamsin", "Zed", "GatorBait", "Luz", "Pike", "Wren", "Jojo", "Keys4Life", "Nico", "Sol", "Bee", "Orla",
];
const MODS: &[&str] = &[
    "chat", "spawnmanager", "mapmanager", "playernames", "races", "garage", "phone", "jobs", "housing", "hud", "weather-sync", "voice", "scoreboard", "carmeet",
    "photo-mode", "fuel", "bank", "inventory", "dispatch", "radio", "clothing", "tuning", "boats", "minimap", "admin", "anticheat-lite", "emotes", "loading-screen",
];

/// The demo's rows; the first few are also the demo's favourites and history.
pub fn rows() -> Vec<Row> {
    SERVERS
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let room = !s.key.contains(':');
            let address = if room { format!("{}  203.0.113.{}:30120", s.key, 10 + i) } else { s.key.to_string() };
            let shown = usize::from(s.clients).min(NAMES.len());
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
                favourite: matches!(s.key, "K7Q2MZ" | "H3E1ST" | "203.0.113.60:30120"),
                lan: s.lan,
                public: room,
                description: s.desc.into(),
                tags: vimp_proto::status::parse_tags(s.tags),
                gametype: s.mode.into(),
                icon: String::new(),
                banner: String::new(),
                players: (0..shown).map(|k| NAMES[(i * 7 + k) % NAMES.len()].to_string()).collect(),
                mods: if s.ping.is_some() { MODS.iter().take(6 + (i * 7) % 23).map(|m| m.to_string()).collect() } else { Vec::new() },
                join_id: None,
            }
        })
        .collect()
}

/// The demo's history (recently joined keys).
pub fn recent() -> Vec<&'static str> {
    vec!["D9F3KM", "K7Q2MZ", "203.0.113.60:30120", "203.0.113.40:30120"]
}
