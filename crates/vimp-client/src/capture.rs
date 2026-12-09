//! The bug-report capture (F9 by default, `capture_key` in vimp.ini): one text file with what
//! this game knows right now about every player (what their game last sent and what their copy
//! here shows) and the nearest networked entities, for a report of a sync bug ("his car was over
//! there on my screen"). Written next to the logs, so the Send-Logs script takes it along.
//!
//! The idea of a one-key snapshot of both sides for testers is ReVIved-MP's (DerpyLeader); the
//! format is vimp's own. No addresses or paths go in it.

use std::fmt::Write as _;

use vimp_proto::{EntityKind, EntityState, PlayerState, entity_flags, flags};

/// F9 (F4 is the Script Hook VI .NET console, F5 VI Menu, F7 vimp's menu, F8 and F10 the emulator's).
pub const DEFAULT_KEY: u32 = 0x78;
/// The nearest entities listed.
pub const NEAREST: usize = 12;
/// Captures kept apart (ms): a held key makes one.
pub const MIN_GAP_MS: u64 = 1000;

/// One player as this game sees them.
#[derive(Debug, Clone, Default)]
pub struct PlayerRow {
    pub id: u16,
    pub name: String,
    /// What their game last sent (the local player: what it reads now).
    pub sent: Option<PlayerState>,
    /// Their copy here: the slot's state, its position and health in this game.
    pub slot: String,
    pub here: Option<[f32; 3]>,
    pub here_health: Option<i32>,
}

/// One networked entity as this game sees it.
#[derive(Debug, Clone)]
pub struct EntityRow {
    pub net_id: u32,
    pub kind: EntityKind,
    pub model: u64,
    pub owner: u16,
    pub ours: bool,
    pub slot: String,
    pub here: Option<[f32; 3]>,
    pub here_health: Option<i32>,
    /// What its owner last sent (ours: none, it is read from the game).
    pub sent: Option<EntityState>,
}

/// Everything in one capture.
#[derive(Debug, Clone, Default)]
pub struct Capture {
    pub unix_s: u64,
    pub now_ms: u64,
    pub me: u16,
    pub protocol: u16,
    pub phase: String,
    pub role: String,
    pub wanted: Vec<(u16, u8)>,
    pub players: Vec<PlayerRow>,
    pub entities: Vec<EntityRow>,
}

/// `vimp-capture-YYYYMMDD-HHMMSS.txt` (UTC).
pub fn file_name(unix_s: u64) -> String {
    let (y, mo, d) = civil(unix_s / 86_400);
    let s = unix_s % 86_400;
    format!("vimp-capture-{y:04}{mo:02}{d:02}-{:02}{:02}{:02}.txt", s / 3600, s / 60 % 60, s % 60)
}

/// Days since 1970-01-01 as (year, month, day) (the proleptic Gregorian calendar).
fn civil(days: u64) -> (i64, u32, u32) {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// A player's flags by name.
pub fn flag_names(f: u16) -> String {
    const NAMES: [(u16, &str); 13] = [
        (flags::SPRINTING, "sprint"),
        (flags::RUNNING, "run"),
        (flags::WALKING, "walk"),
        (flags::JUMPING, "jump"),
        (flags::CLIMBING, "climb"),
        (flags::IN_VEHICLE, "in-vehicle"),
        (flags::ENTERING_VEHICLE, "entering"),
        (flags::DEAD, "dead"),
        (flags::AIMING, "aim"),
        (flags::SHOOTING, "shoot"),
        (flags::CROUCHING, "crouch"),
        (flags::RAGDOLL, "ragdoll"),
        (flags::POINTING, "point"),
    ];
    let v: Vec<&str> = NAMES.iter().filter(|(b, _)| f & b != 0).map(|(_, n)| *n).collect();
    if v.is_empty() { "-".into() } else { v.join(",") }
}

fn v3(p: [f32; 3]) -> String {
    format!("({:.2}, {:.2}, {:.2})", p[0], p[1], p[2])
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn kind(k: EntityKind) -> &'static str {
    match k {
        EntityKind::Ped => "ped",
        EntityKind::Vehicle => "vehicle",
        EntityKind::Object => "object",
    }
}

/// The capture as text.
pub fn render(c: &Capture) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "vimp capture (protocol {}), unix time {}, client clock {} ms", c.protocol, c.unix_s, c.now_ms);
    let _ = writeln!(o, "me: player {}, {}, population: {}", c.me, c.phase, c.role);
    if !c.wanted.is_empty() {
        let w: Vec<String> = c.wanted.iter().map(|(p, l)| format!("{p}:{l}")).collect();
        let _ = writeln!(o, "wanted levels (player:stars): {}", w.join(" "));
    }
    let _ = writeln!(o, "\n== players ({}) ==", c.players.len());
    for p in &c.players {
        let who = if p.id == c.me { " (me)" } else { "" };
        let _ = writeln!(o, "player {} {:?}{who}", p.id, p.name);
        match &p.sent {
            Some(s) => {
                let _ = writeln!(
                    o,
                    "  sent:  pos {} heading {:.2} vel {} speed {:.2} health {} flags {} [{}] model {:#x} weapon {:#010x} vehicle {} seat {} t {}",
                    v3(s.pos),
                    s.heading,
                    v3(s.vel),
                    s.speed,
                    s.health,
                    s.flags,
                    flag_names(s.flags),
                    s.model,
                    s.weapon,
                    s.vehicle,
                    s.seat,
                    s.time_ms
                );
            }
            None => {
                let _ = writeln!(o, "  sent:  nothing yet");
            }
        }
        if p.id != c.me {
            let err = match (p.here, &p.sent) {
                (Some(h), Some(s)) => format!(" off by {:.2} m", dist(h, s.pos)),
                _ => String::new(),
            };
            let _ = writeln!(o, "  here:  {} pos {} health {}{err}", p.slot, p.here.map_or("-".into(), v3), p.here_health.map_or("-".into(), |h| h.to_string()));
        }
    }
    let _ = writeln!(o, "\n== nearest entities ({}) ==", c.entities.len());
    for e in &c.entities {
        let _ = writeln!(
            o,
            "#{} {} model {:#x} owner {}{} {}: here pos {} health {}",
            e.net_id,
            kind(e.kind),
            e.model,
            e.owner,
            if e.ours { " (ours)" } else { "" },
            e.slot,
            e.here.map_or("-".into(), v3),
            e.here_health.map_or("-".into(), |h| h.to_string())
        );
        if let Some(s) = &e.sent {
            let err = e.here.map_or(String::new(), |h| format!(" off by {:.2} m", dist(h, s.pos)));
            let dead = if s.flags & entity_flags::DEAD != 0 { " dead" } else { "" };
            let _ = writeln!(o, "  sent: pos {} rot {} vel {} health {}{dead} vehicle {} seat {} t {}{err}", v3(s.pos), v3(s.rot), v3(s.vel), s.health, s.vehicle, s.seat, s.time_ms);
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_carry_the_date() {
        assert_eq!(file_name(0), "vimp-capture-19700101-000000.txt");
        // 2026-12-09 13:05:07 UTC.
        assert_eq!(file_name(1_796_821_507), "vimp-capture-20261209-130507.txt");
        assert_eq!(file_name(951_782_400), "vimp-capture-20000229-000000.txt", "a leap day");
    }

    #[test]
    fn a_capture_reads_well() {
        let me = PlayerState { pos: [1.0, 2.0, 3.0], health: 200, flags: flags::RUNNING | flags::AIMING, ..Default::default() };
        let bob = PlayerState { pos: [10.0, 0.0, 0.0], health: 150, ..Default::default() };
        let c = Capture {
            me: 1,
            protocol: 14,
            phase: "ready".into(),
            role: "host of [2]".into(),
            wanted: vec![(2, 3)],
            players: vec![
                PlayerRow { id: 1, name: "Ann".into(), sent: Some(me), ..Default::default() },
                PlayerRow { id: 2, name: "Bob".into(), sent: Some(bob), slot: "live".into(), here: Some([13.0, 4.0, 0.0]), here_health: Some(150) },
            ],
            entities: vec![EntityRow {
                net_id: 7,
                kind: EntityKind::Ped,
                model: 0x1111,
                owner: 2,
                ours: false,
                slot: "live".into(),
                here: Some([0.0; 3]),
                here_health: Some(100),
                sent: Some(EntityState { pos: [0.0, 3.0, 4.0], health: 100, flags: entity_flags::DEAD, ..Default::default() }),
            }],
            ..Default::default()
        };
        let t = render(&c);
        for want in ["player 1 \"Ann\" (me)", "flags 130 [run,aim]", "player 2 \"Bob\"", "off by 5.00 m", "wanted levels (player:stars): 2:3", "#7 ped model 0x1111 owner 2 live", "health 100 dead"] {
            assert!(t.contains(want), "{want:?} in:\n{t}");
        }
        assert_eq!(flag_names(0), "-");
    }
}
