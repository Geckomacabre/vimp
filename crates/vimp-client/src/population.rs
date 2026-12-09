//! Population sync: players near each other see one game's ambient peds and traffic.
//!
//! Off by default (`shared_population` in vimp.ini) until it is seen working in a two-player game.
//!
//! - The server pairs players who opted in and are within `sv_populationRange` (85 m) of each
//!   other, and names one of them the population host (`ServerMsg::Population`): the highest
//!   `population_priority`, then the lowest id (usually the one hosting).
//! - The host's game makes the population. Its sync area is a circle of `radius` m around the
//!   midpoint between the host and each follower: both players stand in it, and the host's game has
//!   its own population there (a game only makes peds and traffic around its own player). Ambient
//!   peds and vehicles in it are found by Larp's `world_get_all` pool walk (else by sampling
//!   `closest_ambient`). Ten times a second the nearest are chosen, at most `max_vehicles` cars
//!   and `max_peds` peds (a car's driver comes with it and counts as one of the peds); those already shared are kept while they stay
//!   within [`KEEP`] x the radius and are not much further than a new one, so the set does not
//!   churn. Each is networked (`EntityCreate { population: true }`) and streamed ten times a
//!   second; one no longer chosen is let go (EntityDelete; the host's game keeps its own).
//! - A follower shows them as replicas, keeps its game from making population
//!   (`suppress_population`, every tick) and, with `cleanup`, removes the ambient peds and cars its
//!   game already had in the sync area.
//! - Deaths, damage and destruction travel as for any networked entity (see [`crate::combat`]).
//!
//! Replicas further than `cull_range` are not made (and are removed when they get that far), and
//! only a few are made at once, nearest first: a slow PC is not flooded.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use vimp_proto::SERVER_ID;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopulationConfig {
    /// Share population with a nearby player (host) and show theirs (follower).
    pub enabled: bool,
    /// The sync area's radius around the midpoint of host and follower (m).
    pub radius: f32,
    pub max_peds: usize,
    pub max_vehicles: usize,
    /// The host chooses and streams its shared entities this often (ms): 10 Hz.
    pub rate_ms: u64,
    /// Probes (closest-entity searches) a frame.
    pub probes_per_frame: usize,
    /// A follower deletes its own game's ambient peds and cars in the sync area.
    pub cleanup: bool,
    /// Sent to the server (ClientMsg::Prefs): higher runs the population (1..255; 0 is sent when
    /// sharing is off, and the server leaves this player out).
    pub priority: u8,
    /// Replicas further than this are not made (m).
    pub cull_range: f32,
    /// Most replicas being made at once.
    pub max_spawning: usize,
    /// Police across players with it (see [`crate::police`]).
    pub police: bool,
    /// Shared NPCs dressed from their original's outfit asset ([`OutfitReads`]).
    pub npc_outfits: bool,
}

impl Default for PopulationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: 85.0,
            max_peds: 12,
            max_vehicles: 12,
            rate_ms: 100,
            probes_per_frame: 4,
            cleanup: true,
            priority: 1,
            cull_range: 400.0,
            max_spawning: 3,
            police: true,
            npc_outfits: true,
        }
    }
}

/// A shared entity is let go only beyond this times the radius (hysteresis).
pub const KEEP: f32 = 1.15;
/// A new entity takes the place of a shared one only when nearer by more than this (m).
pub const SWAP_MARGIN: f32 = 10.0;

/// Halfway between two players.
pub fn midpoint(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5]
}

/// The host's sync centres: the midpoint between it and each follower.
pub fn centres(host: [f32; 3], followers: &[[f32; 3]]) -> Vec<[f32; 3]> {
    followers.iter().map(|f| midpoint(host, *f)).collect()
}

/// The next time something done every `every` ms is due, on a fixed schedule: a tick that comes
/// a little late does not push the rest back (`now + every` on a 25-40 ms tick gave ~8 a second,
/// not 10); one far behind starts again from now.
pub fn next_due(due: u64, now: u64, every: u64) -> u64 {
    let every = every.max(1);
    if now.saturating_sub(due) >= every { now + every } else { due + every }
}

/// This client's population role.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Role {
    /// Its own population, unshared.
    #[default]
    Solo,
    /// Shares its population with these players.
    Host(Vec<u16>),
    /// Shows this player's population; makes none.
    Follower(u16),
}

impl Role {
    pub fn from_msg(me: u16, host: u16, followers: Vec<u16>) -> Self {
        if host == SERVER_ID {
            Role::Solo
        } else if host == me {
            Role::Host(followers)
        } else {
            Role::Follower(host)
        }
    }
}

/// Probe points around a centre, as (offset, search radius): the centre, then rings at 25, 55
/// and 90 m with 8, 12 and 16 points. Cycled through a few a frame.
pub fn probe(i: usize) -> ([f32; 2], f32) {
    const RINGS: [(f32, usize, f32); 3] = [(25.0, 8, 16.0), (55.0, 12, 22.0), (90.0, 16, 28.0)];
    let mut i = i % probe_count();
    if i == 0 {
        return ([0.0, 0.0], 18.0);
    }
    i -= 1;
    for (r, n, search) in RINGS {
        if i < n {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            return ([r * a.cos(), r * a.sin()], search);
        }
        i -= n;
    }
    ([0.0, 0.0], 18.0)
}

pub fn probe_count() -> usize {
    1 + 8 + 12 + 16
}

/// Every how many sends an owned entity is streamed, by its distance to the nearest other
/// player (FiveM scales its sync rate the same way).
pub fn send_every(nearest_player_m: f32) -> u32 {
    if nearest_player_m < 50.0 {
        1
    } else if nearest_player_m < 150.0 {
        2
    } else {
        4
    }
}

/// Which candidates to share, given (key, distance to the nearest centre): at most `max`, nearest
/// first, new ones within `radius`; those in `live` (shared already) stay up to [`KEEP`] x the radius
/// and count [`SWAP_MARGIN`] m nearer than they are, so a newcomer only a little nearer does not
/// make the set flip (each flip deletes a replica and makes another in the follower's game).
pub fn choose<K: Copy + Eq + Hash>(mut c: Vec<(K, f32)>, live: &HashSet<K>, radius: f32, max: usize) -> Vec<K> {
    c.retain(|(k, d)| *d <= radius || (live.contains(k) && *d <= radius * KEEP));
    let rank = |k: &K, d: f32| if live.contains(k) { d - SWAP_MARGIN } else { d };
    c.sort_by(|a, b| rank(&a.0, a.1).partial_cmp(&rank(&b.0, b.1)).unwrap_or(std::cmp::Ordering::Equal));
    c.into_iter().take(max).map(|(k, _)| k).collect()
}

/// Outfit reads a population host makes in one pass, how often a pass runs, and how often each
/// shared ped is read again (a ped the game has just made may still be dressing; ReVIved-MP read
/// theirs every 6 s and sent a changed one again).
pub const OUTFIT_READS_PER_PASS: usize = 2;
pub const OUTFIT_PASS_MS: u64 = 250;
pub const OUTFIT_RECHECK_MS: u64 = 6000;
/// A ped whose outfit could not be read is tried again this soon.
pub const OUTFIT_RETRY_MS: u64 = 2000;

/// Which shared peds' outfits a population host reads, and what it last sent for each.
#[derive(Debug, Default)]
pub struct OutfitReads {
    /// Net id -> (when it is next read, the outfit last sent).
    seen: HashMap<u32, (u64, Option<[u32; 3]>)>,
    next_pass_ms: u64,
}

impl OutfitReads {
    /// The peds to read now, of those the host owns (`owned`): never-read ones first, then the
    /// longest due; [`OUTFIT_READS_PER_PASS`] at most, once every [`OUTFIT_PASS_MS`].
    pub fn due(&mut self, now_ms: u64, owned: &[u32]) -> Vec<u32> {
        self.seen.retain(|id, _| owned.contains(id));
        if now_ms < self.next_pass_ms {
            return Vec::new();
        }
        self.next_pass_ms = now_ms + OUTFIT_PASS_MS;
        let mut due: Vec<(u64, u32)> = owned.iter().filter_map(|id| match self.seen.get(id) {
            None => Some((0, *id)),
            Some((next, _)) if *next <= now_ms => Some((*next, *id)),
            _ => None,
        }).collect();
        due.sort_unstable();
        due.into_iter().take(OUTFIT_READS_PER_PASS).map(|(_, id)| id).collect()
    }

    /// What reading `id` gave: the outfit to send, when it is new or changed.
    pub fn read(&mut self, id: u32, got: Option<[u32; 3]>, now_ms: u64) -> Option<[u32; 3]> {
        let e = self.seen.entry(id).or_insert((0, None));
        e.0 = now_ms + if got.is_some() { OUTFIT_RECHECK_MS } else { OUTFIT_RETRY_MS };
        let send = got.filter(|g| e.1 != Some(*g));
        if send.is_some() {
            e.1 = send;
        }
        send
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_from_the_server() {
        assert_eq!(Role::from_msg(2, SERVER_ID, vec![]), Role::Solo);
        assert_eq!(Role::from_msg(2, 2, vec![3]), Role::Host(vec![3]));
        assert_eq!(Role::from_msg(2, 1, vec![]), Role::Follower(1));
    }

    #[test]
    fn probes_cover_rings() {
        let n = probe_count();
        assert_eq!(probe(0), ([0.0, 0.0], 18.0));
        let far = (0..n).map(|i| probe(i).0).map(|p| (p[0] * p[0] + p[1] * p[1]).sqrt()).fold(0.0f32, f32::max);
        assert!((far - 90.0).abs() < 0.01);
        assert_eq!(probe(n), probe(0), "cycles");
    }

    #[test]
    fn nearest_within_budget() {
        let none = HashSet::new();
        let c = vec![(1, 50.0), (2, 10.0), (3, 300.0), (4, 30.0)];
        assert_eq!(choose(c, &none, 100.0, 2), vec![2, 4]);
        assert_eq!(send_every(10.0), 1);
        assert_eq!(send_every(100.0), 2);
        assert_eq!(send_every(500.0), 4);
    }

    #[test]
    fn shared_ones_are_kept_against_slightly_nearer_newcomers() {
        // 1 is shared at 40 m; 2 is new at 35 m: 1 stays (budget 1).
        let live: HashSet<u32> = [1].into_iter().collect();
        assert_eq!(choose(vec![(1, 40.0), (2, 35.0)], &live, 85.0, 1), vec![1]);
        // Much nearer (20 m): 2 takes its place.
        assert_eq!(choose(vec![(1, 40.0), (2, 20.0)], &live, 85.0, 1), vec![2]);
        // Just past the radius: kept; past KEEP x radius: let go. A new one just past: not taken.
        assert_eq!(choose(vec![(1, 90.0)], &live, 85.0, 12), vec![1]);
        assert!(choose(vec![(1, 85.0 * KEEP + 1.0)], &live, 85.0, 12).is_empty());
        assert!(choose(vec![(2, 90.0)], &live, 85.0, 12).is_empty());
    }

    #[test]
    fn ten_a_second_on_a_slow_tick() {
        // Ticks every 35 ms: due times stay on the 100 ms grid, so 10 a second.
        let (mut due, mut n) = (0u64, 0);
        for now in (0..10_000u64).step_by(35) {
            if now >= due {
                due = next_due(due, now, 100);
                n += 1;
            }
        }
        assert!((99..=101).contains(&n), "{n}");
        assert_eq!(next_due(100, 5000, 100), 5100, "far behind: from now");
    }

    #[test]
    fn the_area_is_around_the_midpoints() {
        assert_eq!(midpoint([0.0, 0.0, 10.0], [80.0, -20.0, 30.0]), [40.0, -10.0, 20.0]);
        assert_eq!(centres([0.0; 3], &[[10.0, 0.0, 0.0], [0.0, 60.0, 0.0]]), vec![[5.0, 0.0, 0.0], [0.0, 30.0, 0.0]]);
        let d = PopulationConfig::default();
        assert!(!d.enabled, "off until seen working");
        assert_eq!((d.radius, d.max_peds, d.max_vehicles, d.rate_ms), (85.0, 12, 12, 100));
    }

    #[test]
    fn outfits_are_read_new_first_and_sent_on_change() {
        let mut o = OutfitReads::default();
        let owned = [1, 2, 3];
        assert_eq!(o.due(0, &owned), vec![1, 2]);
        assert_eq!(o.read(1, Some([7, 7, 7]), 0), Some([7, 7, 7]));
        assert_eq!(o.read(2, None, 0), None, "unreadable: tried again soon");
        assert!(o.due(100, &owned).is_empty(), "one pass every OUTFIT_PASS_MS");
        assert_eq!(o.due(OUTFIT_PASS_MS, &owned), vec![3], "the unread one; 2 waits OUTFIT_RETRY_MS");
        o.read(3, Some([8, 8, 8]), OUTFIT_PASS_MS);
        assert_eq!(o.due(OUTFIT_RETRY_MS, &owned), vec![2]);
        assert_eq!(o.read(2, Some([5, 5, 5]), OUTFIT_RETRY_MS), Some([5, 5, 5]));
        // Read again later: unchanged is not sent, changed is.
        assert_eq!(o.due(OUTFIT_RECHECK_MS, &owned), vec![1]);
        assert_eq!(o.read(1, Some([7, 7, 7]), OUTFIT_RECHECK_MS), None);
        assert_eq!(o.read(3, Some([9, 9, 9]), OUTFIT_RECHECK_MS), Some([9, 9, 9]));
        // A ped no longer owned is forgotten.
        o.due(10 * OUTFIT_RECHECK_MS, &[3]);
        assert_eq!(o.seen.len(), 1);
    }
}
