//! Population sync, after FiveM's OneSync (reimplemented): players near each other see one
//! game's ambient peds and traffic.
//!
//! - The server picks a population host for each group of nearby players (`ServerMsg::
//!   Population`): by `population_priority`, then the lowest id.
//! - The host finds its game's ambient peds and vehicles near its followers (listed by
//!   `ambient_near`, Larp's `world_get_all` pool walk, every pass; where the host cannot list, by
//!   sampling `closest_ambient` around them), networks the nearest
//!   (`EntityCreate { population: true }`, at most `max_peds` / `max_vehicles`), streams them at a
//!   rate scaled by distance, and lets them go (EntityDelete; the game keeps its own) when they
//!   leave the radius or the budget. A vehicle's driver is taken with it, so clones are driven.
//! - A follower keeps its game from making population (`suppress_population`) and, with
//!   `cleanup`, removes the ambient peds and cars its game already had near it: what it sees is
//!   the host's, as clones (networked entities like any other).
//! - Deaths, damage and destruction travel as for any networked entity (see [`crate::combat`]).
//!
//! Clones further than `cull_range` are not made (and are removed when they get that far), and
//! only a few are made at once, nearest first: a slow PC is not flooded.

use vimp_proto::SERVER_ID;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopulationConfig {
    /// Share population with nearby players (host) and show theirs (follower).
    pub enabled: bool,
    /// Ambient entities this near a follower are shared (m).
    pub radius: f32,
    pub max_peds: usize,
    pub max_vehicles: usize,
    /// Probes (closest-entity searches) a frame.
    pub probes_per_frame: usize,
    /// A follower deletes its own game's ambient peds and cars near it.
    pub cleanup: bool,
    /// Sent to the server (ClientMsg::Prefs): higher runs the population; 0 only if nobody else.
    pub priority: u8,
    /// Replicas further than this are not made (m).
    pub cull_range: f32,
    /// Most replicas being made at once.
    pub max_spawning: usize,
}

impl Default for PopulationConfig {
    fn default() -> Self {
        Self { enabled: true, radius: 110.0, max_peds: 20, max_vehicles: 12, probes_per_frame: 4, cleanup: true, priority: 1, cull_range: 400.0, max_spawning: 3 }
    }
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

/// Which candidates to share: the nearest `max` within `radius`, given (key, distance).
pub fn choose<K: Copy>(mut c: Vec<(K, f32)>, radius: f32, max: usize) -> Vec<K> {
    c.retain(|(_, d)| *d <= radius);
    c.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    c.into_iter().take(max).map(|(k, _)| k).collect()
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
        let c = vec![(1, 50.0), (2, 10.0), (3, 300.0), (4, 30.0)];
        assert_eq!(choose(c, 100.0, 2), vec![2, 4]);
        assert_eq!(send_every(10.0), 1);
        assert_eq!(send_every(100.0), 2);
        assert_eq!(send_every(500.0), 4);
    }
}
