//! Police across players, fitted to population sync (ReVIved-MP's A116, reimplemented).
//!
//! In a shared area one game, the population host, makes the peds; the others show copies. The
//! game's wanted system only knows its own player, so on the host's game the police never go
//! after a follower who is wanted, and on a follower's game the copies of officers chasing the
//! host stand about with nothing to shoot. What they found, and what is done here:
//!
//! - **The host sends its police after a wanted follower.** Police are the peds in the game's cop
//!   relationship group. Every [`DISPATCH_EVERY_MS`] up to [`DISPATCH_PER_PASS`] officers within
//!   [`DISPATCH_RANGE_M`] of a wanted follower's copy are given the game's combat task against that
//!   copy, each officer once per player in [`DISPATCH_AGAIN_MS`] (asked again sooner, the task starts
//!   over and never gets anywhere).
//! - **Armed peds' shots are counted by their ammo** (the game's "is shooting" flag is up for a
//!   frame and is mostly missed). The host reports each armed ped it owns ([`Armed`]): weapon,
//!   the player it fights, police or not, a wrapping shot count; followers hold the weapon on the
//!   copy and fire the new shots from it at that player. A bullet aimed at the follower itself
//!   hurts ([`NPC_BULLET_DAMAGE`]); what it does to another player is that player's own game's
//!   business (its copy of the same ped shoots it there).
//! - **Watchers don't get wanted.** A follower standing near a wanted host is seen by the host's
//!   officers' copies and the game gives it stars of its own. While the host it follows is wanted
//!   and it was not, its game's maximum wanted level is 0 ([`Watcher`]); put back after.
//!
//! On with population sync (`police_sync` in vimp.ini, on by default).

use std::collections::HashMap;

use vimp_proto::{EntityCombat, SERVER_ID, combat_flags};

use crate::game::GameRef;

/// How often the host looks at its armed peds (ms).
pub const SCAN_MS: u64 = 250;
/// A changed report goes out no sooner than this after the last (ms), an unchanged one every
/// [`RESEND_MS`] while the ped is armed.
pub const SEND_GAP_MS: u64 = 120;
pub const RESEND_MS: u64 = 3000;
/// Ammo dropping by more than this between two looks is a reload or a refill, not shots.
pub const MAX_SHOTS_SEEN: i32 = 8;
/// Most shots a follower plays from one report.
pub const MAX_SHOTS_PLAYED: u8 = 4;
/// What one NPC bullet aimed at the local player does.
pub const NPC_BULLET_DAMAGE: i32 = 8;
pub const DISPATCH_EVERY_MS: u64 = 2000;
pub const DISPATCH_PER_PASS: usize = 4;
pub const DISPATCH_RANGE_M: f32 = 80.0;
pub const DISPATCH_AGAIN_MS: u64 = 20_000;

/// What the game says about a ped and its gun.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PedCombat {
    /// In hand (0 or the unarmed hash: none).
    pub weapon: u32,
    /// Its current combat target.
    pub target: Option<GameRef>,
    pub police: bool,
    /// Rounds it has for that weapon.
    pub ammo: Option<i32>,
}

/// The host's view of one armed ped it owns.
#[derive(Debug, Clone, Default)]
pub struct Armed {
    shots: u8,
    ammo: Option<(u32, i32)>,
    sent: Option<(EntityCombat, u64)>,
}

impl Armed {
    /// This look at it (`target`: the player id it fights, [`SERVER_ID`] none). The report to
    /// send, when one is due.
    pub fn update(&mut self, entity: u32, read: &PedCombat, target: u16, now_ms: u64) -> Option<EntityCombat> {
        if let (Some(a), Some((w, before))) = (read.ammo, self.ammo)
            && w == read.weapon
            && a < before
            && before - a <= MAX_SHOTS_SEEN
        {
            self.shots = self.shots.wrapping_add((before - a) as u8);
        }
        self.ammo = read.ammo.map(|a| (read.weapon, a));
        let mut flags = 0;
        if target != SERVER_ID {
            flags |= combat_flags::FIGHTING;
        }
        if read.police {
            flags |= combat_flags::POLICE;
        }
        let now = EntityCombat { entity, weapon: read.weapon, target, flags, shots: self.shots };
        let due = match self.sent {
            None => true,
            Some((s, t)) => (s != now && now_ms.saturating_sub(t) >= SEND_GAP_MS) || now_ms.saturating_sub(t) >= RESEND_MS,
        };
        if due {
            self.sent = Some((now, now_ms));
        }
        due.then_some(now)
    }

    /// The ped put its gun away, died or went: the report that says so.
    pub fn gone(entity: u32) -> EntityCombat {
        EntityCombat { entity, ..EntityCombat::default() }
    }
}

/// A follower's view of one armed copy: the weapon it holds and the shots played.
#[derive(Debug, Clone, Copy, Default)]
pub struct Copy {
    pub weapon: u32,
    shots: Option<u8>,
}

impl Copy {
    /// A report came: how many new shots to play (at most [`MAX_SHOTS_PLAYED`]; none on the first
    /// report, whose count says nothing about what happened since).
    pub fn heard(&mut self, c: &EntityCombat) -> u8 {
        self.weapon = c.weapon;
        let fresh = self.shots.map_or(0, |s| c.shots.wrapping_sub(s));
        self.shots = Some(c.shots);
        fresh.min(MAX_SHOTS_PLAYED)
    }
}

/// Offsets (x, y, up) from a ped's position (its middle) for the bullets of a burst, in turn: within
/// 0.4 m across and from belly to shoulder height, so a burst doesn't put every round through one point.
const SPREAD: [[f32; 3]; 8] = [
    [0.0, 0.0, 0.45],
    [0.3, -0.1, 0.25],
    [-0.25, 0.2, 0.5],
    [0.1, 0.35, 0.15],
    [-0.3, -0.2, 0.4],
    [0.2, 0.25, 0.55],
    [-0.1, -0.35, 0.3],
    [0.35, 0.1, 0.55],
];

/// Where the `i`th bullet of a burst lands around `at` (the target's position).
pub fn spread(at: [f32; 3], i: u32) -> [f32; 3] {
    let o = SPREAD[i as usize % SPREAD.len()];
    [at[0] + o[0], at[1] + o[1], at[2] + o[2]]
}

/// The host sending its police after wanted followers' copies.
#[derive(Debug, Default)]
pub struct Dispatch {
    next_ms: u64,
    /// Officer -> (the player it was sent after, when).
    tasked: HashMap<GameRef, (u16, u64)>,
    pub sent: u64,
}

impl Dispatch {
    /// `wanted`: (player, its copy, where) for each wanted follower; `police`: (officer, where,
    /// its current target) near them. The officers to send, and after whom.
    pub fn pass(&mut self, now_ms: u64, wanted: &[(u16, GameRef, [f32; 3])], police: &[(GameRef, [f32; 3], Option<GameRef>)]) -> Vec<(GameRef, GameRef)> {
        if now_ms < self.next_ms || wanted.is_empty() || police.is_empty() {
            return Vec::new();
        }
        self.next_ms = now_ms + DISPATCH_EVERY_MS;
        self.tasked.retain(|_, (_, t)| now_ms.saturating_sub(*t) < DISPATCH_AGAIN_MS * 3);
        let mut out = Vec::new();
        for &(player, copy, at) in wanted {
            let mut n = 0;
            for &(cop, pos, target) in police {
                if n >= DISPATCH_PER_PASS {
                    break;
                }
                if target == Some(copy) || dist(pos, at) > DISPATCH_RANGE_M || out.iter().any(|(c, _)| *c == cop) {
                    continue;
                }
                if self.tasked.get(&cop).is_some_and(|(p, t)| *p == player && now_ms.saturating_sub(*t) < DISPATCH_AGAIN_MS) {
                    continue;
                }
                self.tasked.insert(cop, (player, now_ms));
                out.push((cop, copy));
                n += 1;
            }
        }
        self.sent += out.len() as u64;
        out
    }
}

/// A follower's maximum wanted level while the host it follows is wanted.
#[derive(Debug, Default)]
pub struct Watcher {
    /// The maximum before it was set to 0.
    capped: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// Read the maximum and set it to 0.
    Lower,
    /// Put the maximum back.
    Restore(u8),
}

impl Watcher {
    /// `host_wanted`: the host we follow is wanted; `mine`: our own level. A follower already
    /// wanted when the host became wanted is in it with them and is left alone.
    pub fn want(&mut self, host_wanted: bool, mine: u8) -> Option<Cap> {
        match self.capped {
            None if host_wanted && mine == 0 => Some(Cap::Lower),
            Some(before) if !host_wanted => {
                self.capped = None;
                Some(Cap::Restore(before))
            }
            _ => None,
        }
    }

    /// The maximum read before lowering it (0, or nothing read: the game's usual 5).
    pub fn lowered(&mut self, before: Option<u8>) {
        self.capped = Some(before.filter(|b| *b > 0).unwrap_or(5));
    }

    pub fn is_capped(&self) -> bool {
        self.capped.is_some()
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armed_peds_count_shots_by_ammo_and_report_on_change() {
        let mut a = Armed::default();
        let pistol = PedCombat { weapon: 7, target: None, police: true, ammo: Some(30) };
        let first = a.update(5, &pistol, 2, 0).unwrap();
        assert_eq!((first.weapon, first.target, first.flags, first.shots), (7, 2, combat_flags::FIGHTING | combat_flags::POLICE, 0));
        // Three rounds gone: three shots, sent once the gap has passed.
        let fired = PedCombat { ammo: Some(27), ..pistol };
        assert_eq!(a.update(5, &fired, 2, 50), None, "too soon after the last");
        assert_eq!(a.update(5, &fired, 2, 200).map(|c| c.shots), Some(3));
        // A reload (ammo up) or a refill (a big drop) is no shot.
        assert_eq!(a.update(5, &PedCombat { ammo: Some(60), ..pistol }, 2, 400).map(|c| c.shots), None);
        assert_eq!(a.update(5, &PedCombat { ammo: Some(20), ..pistol }, 2, 600), None, "unchanged");
        // Unchanged: again every RESEND_MS.
        assert!(a.update(5, &PedCombat { ammo: Some(20), ..pistol }, 2, 200 + RESEND_MS).is_some());
        assert_eq!(Armed::gone(5).weapon, 0);
    }

    #[test]
    fn copies_play_only_new_shots() {
        let mut c = Copy::default();
        let mut m = EntityCombat { entity: 5, weapon: 7, target: 1, flags: 1, shots: 250 };
        assert_eq!(c.heard(&m), 0, "the first report says nothing new");
        m.shots = 252;
        assert_eq!(c.heard(&m), 2);
        m.shots = 3; // wrapped: 252 -> 3 is 7 shots, at most 4 played
        assert_eq!(c.heard(&m), MAX_SHOTS_PLAYED);
        assert_eq!(c.weapon, 7);
        let all: Vec<[f32; 3]> = (0..8).map(|i| spread([0.0; 3], i)).collect();
        for (i, a) in all.iter().enumerate() {
            assert!(a[0].hypot(a[1]) <= 0.4 && (0.1..=0.6).contains(&a[2]), "{a:?}");
            assert!(all[..i].iter().all(|b| b != a), "each bullet of a burst lands somewhere else");
        }
        assert_eq!(spread([1.0, 2.0, 3.0], 8), spread([1.0, 2.0, 3.0], 0), "the table repeats");
    }

    #[test]
    fn police_are_sent_a_few_at_a_time_and_not_again_too_soon() {
        let mut d = Dispatch::default();
        let copy = [9, 9];
        let wanted = [(2u16, copy, [0.0, 0.0, 0.0])];
        let cops: Vec<(GameRef, [f32; 3], Option<GameRef>)> = (0..6).map(|i| ([i, 1], [10.0 * i as f32, 0.0, 0.0], None)).collect();
        let mut police = cops.clone();
        police.push(([50, 1], [200.0, 0.0, 0.0], None)); // too far
        police.push(([51, 1], [5.0, 0.0, 0.0], Some(copy))); // already after it
        let first = d.pass(0, &wanted, &police);
        assert_eq!(first.len(), DISPATCH_PER_PASS);
        assert!(first.iter().all(|(c, t)| *t == copy && c[0] < 6));
        assert!(d.pass(100, &wanted, &police).is_empty(), "every DISPATCH_EVERY_MS");
        let second = d.pass(DISPATCH_EVERY_MS, &wanted, &police);
        assert_eq!(second.len(), 2, "the two not sent yet; the first four wait DISPATCH_AGAIN_MS");
        assert!(d.pass(2 * DISPATCH_EVERY_MS, &wanted, &police).is_empty());
        assert_eq!(d.pass(DISPATCH_AGAIN_MS + 2 * DISPATCH_EVERY_MS, &wanted, &police).len(), DISPATCH_PER_PASS);
        assert!(d.pass(10 * DISPATCH_AGAIN_MS, &[], &police).is_empty(), "nobody wanted");
    }

    #[test]
    fn watchers_are_kept_out_of_the_hosts_chase() {
        let mut w = Watcher::default();
        assert_eq!(w.want(false, 0), None);
        assert_eq!(w.want(true, 0), Some(Cap::Lower));
        w.lowered(Some(5));
        assert!(w.is_capped());
        assert_eq!(w.want(true, 0), None);
        assert_eq!(w.want(false, 0), Some(Cap::Restore(5)));
        assert!(!w.is_capped());
        // Wanted already when the host was: in it with them, left alone.
        assert_eq!(w.want(true, 2), None);
        // Nothing readable: the game's usual 5 put back.
        let mut w = Watcher::default();
        w.want(true, 0);
        w.lowered(None);
        assert_eq!(w.want(false, 0), Some(Cap::Restore(5)));
    }
}
