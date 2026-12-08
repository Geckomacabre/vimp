//! Co-op between players: shared wanted level, a compass to the others (and optional map blips),
//! quick chat, teleporting to a friend and summoning one (with their consent), shared props and
//! the story co-op status (the host's mission, objective and a cutscene skip vote).
//!
//! The messages are [`vimp_proto::CoopMsg`], relayed by the server. The game side of each part
//! is a [`crate::Game`] method whose default does nothing, so a game that cannot read or do
//! something simply leaves that part out.

use std::collections::BTreeMap;

use vimp_proto::CoopMsg;

use crate::game::GameRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoopConfig {
    /// The others' name, distance, direction and wanted level in the chat panel (`compass`).
    pub compass: bool,
    /// A map blip on each other player (`friend_blips`, off: not yet seen in a game).
    pub friend_blips: bool,
    /// Lose the police together (`shared_wanted`, off): when another player who was wanted gets
    /// away, your wanted level is cleared too. Levels are always sent and shown.
    pub shared_wanted: bool,
    /// Props you spawn (mission-entity objects near you that vimp did not make, e.g. a trainer's
    /// prop spawner) are networked for everyone (`share_props`, off: lists the game's objects).
    pub share_props: bool,
    /// Story co-op (`story_coop`, off): your mission, stage and objective are sent; the others'
    /// are shown, the objective as a map blip; cutscene skip votes are counted.
    pub story: bool,
}

impl Default for CoopConfig {
    fn default() -> Self {
        Self { compass: true, friend_blips: false, shared_wanted: false, share_props: false, story: false }
    }
}

/// How long a summon request may be accepted (ms).
pub const SUMMON_MS: u64 = 30_000;
/// How often the local wanted level and mission are read (ms).
pub const READ_MS: u64 = 500;
/// A mission status is sent again this often while unchanged (ms), for late joiners.
pub const MISSION_AGAIN_MS: u64 = 5_000;
/// Props within this many metres of the local player are shared (`share_props`).
pub const PROP_RANGE_M: f32 = 60.0;
/// Listed objects checked per tick, and the time between two listings (ms).
pub const PROP_CHECKS_PER_TICK: usize = 24;
pub const PROP_LIST_MS: u64 = 3_000;

/// What co-op keeps per session.
#[derive(Debug, Default)]
pub struct CoopState {
    /// Every player's wanted level as last heard (ours included).
    pub wanted: BTreeMap<u16, u8>,
    pub my_wanted: Option<u8>,
    pub next_read_ms: u64,
    /// Summon requests to us: from whom, to where, when.
    pub summons: Vec<(u16, [f32; 3], u64)>,
    /// Cutscene skip votes heard (player -> yes), the cutscene playing here, and whether it was
    /// skipped already.
    pub votes: BTreeMap<u16, bool>,
    pub cutscene: Option<u32>,
    pub skipped: bool,
    /// Story: the other players' mission status (player -> mission, stage, objective); ours as
    /// last sent, and when.
    pub missions: BTreeMap<u16, (u32, u16, Option<[f32; 3]>)>,
    pub my_mission: Option<(u32, u16, Option<[f32; 3]>)>,
    pub mission_sent_ms: u64,
    /// The objective shown on our map (whose, where) and its blip.
    pub objective_shown: Option<(u16, [f32; 3])>,
    pub objective_blip: Option<GameRef>,
    /// Map blips put on other players' copies: player -> (copy, blip).
    pub blips: BTreeMap<u16, (GameRef, GameRef)>,
    /// Props networked so far this session (counted for the log).
    pub props_shared: u32,
    /// Props: objects listed and still to check; when to list again.
    pub prop_queue: Vec<GameRef>,
    pub next_prop_list_ms: u64,
    pub next_compass_ms: u64,
}

impl CoopState {
    /// A player left: everything of theirs goes.
    pub fn forget(&mut self, id: u16) {
        self.wanted.remove(&id);
        self.summons.retain(|s| s.0 != id);
        self.votes.remove(&id);
        self.missions.remove(&id);
    }

    /// Whether a skip vote passes: more than half of `players` (everyone, us included) said yes.
    pub fn vote_passes(&self, players: usize) -> bool {
        let yes = self.votes.values().filter(|v| **v).count();
        players > 0 && yes * 2 > players
    }

    /// A summon to us still open, from `from` (None: the newest).
    pub fn take_summon(&mut self, from: Option<u16>, now_ms: u64) -> Option<(u16, [f32; 3])> {
        self.summons.retain(|s| now_ms.saturating_sub(s.2) < SUMMON_MS);
        let i = match from {
            Some(f) => self.summons.iter().rposition(|s| s.0 == f)?,
            None => self.summons.len().checked_sub(1)?,
        };
        let (who, pos, _) = self.summons.remove(i);
        Some((who, pos))
    }
}

/// One of eight compass points from `from` toward `to` (y is north, x east).
pub fn bearing(from: [f32; 3], to: [f32; 3]) -> &'static str {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    if dx.abs() < 0.5 && dy.abs() < 0.5 {
        return "here";
    }
    // Degrees clockwise from north.
    let deg = dx.atan2(dy).to_degrees().rem_euclid(360.0);
    const POINTS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    POINTS[(((deg + 22.5) / 45.0) as usize) % 8]
}

/// A compass row: name, distance (rounded), direction and stars.
pub fn compass_row(name: &str, me: [f32; 3], at: [f32; 3], wanted: u8) -> String {
    let d = ((at[0] - me[0]).powi(2) + (at[1] - me[1]).powi(2) + (at[2] - me[2]).powi(2)).sqrt();
    let dist = if d < 1000.0 { format!("{} m", (d / 10.0).round() as u32 * 10) } else { format!("{:.1} km", d / 1000.0) };
    let stars = if wanted > 0 { format!("  {}", "*".repeat(usize::from(wanted))) } else { String::new() };
    format!("{name}  {dist} {}{stars}", bearing(me, at))
}

/// The message a wanted level change makes, if it changed.
pub fn wanted_change(old: Option<u8>, now: u8) -> Option<CoopMsg> {
    (old != Some(now)).then_some(CoopMsg::Wanted { level: now })
}

/// Whether a friend got away (their level went from some to none) while we are still wanted:
/// with `shared_wanted`, ours is cleared too.
pub fn escape_together(friend_old: u8, friend_now: u8, mine: u8) -> bool {
    friend_old > 0 && friend_now == 0 && mine > 0
}

/// A spot beside `pos` (2 m east) to put a player who teleports to someone.
pub fn beside(pos: [f32; 3]) -> [f32; 3] {
    [pos[0] + 2.0, pos[1], pos[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearings_and_rows() {
        let o = [0.0; 3];
        assert_eq!(bearing(o, [0.0, 10.0, 0.0]), "N");
        assert_eq!(bearing(o, [10.0, 10.0, 0.0]), "NE");
        assert_eq!(bearing(o, [10.0, 0.0, 0.0]), "E");
        assert_eq!(bearing(o, [0.0, -10.0, 0.0]), "S");
        assert_eq!(bearing(o, [-10.0, 0.0, 0.0]), "W");
        assert_eq!(bearing(o, [-10.0, 9.0, 0.0]), "NW");
        assert_eq!(bearing(o, [0.1, 0.0, 0.0]), "here");
        assert_eq!(compass_row("Bob", o, [0.0, 123.0, 0.0], 0), "Bob  120 m N");
        assert_eq!(compass_row("Bob", o, [2500.0, 0.0, 0.0], 3), "Bob  2.5 km E  ***");
    }

    #[test]
    fn wanted_and_escape() {
        assert_eq!(wanted_change(None, 0), Some(CoopMsg::Wanted { level: 0 }));
        assert_eq!(wanted_change(Some(2), 2), None);
        assert!(escape_together(3, 0, 2));
        assert!(!escape_together(0, 0, 2), "was not wanted");
        assert!(!escape_together(3, 1, 2), "still wanted");
        assert!(!escape_together(3, 0, 0), "we are not wanted");
    }

    #[test]
    fn summons_expire_and_votes_need_a_majority() {
        let mut s = CoopState::default();
        s.summons.push((4, [1.0, 2.0, 3.0], 0));
        s.summons.push((5, [4.0, 5.0, 6.0], 10_000));
        assert_eq!(s.take_summon(Some(4), 20_000), Some((4, [1.0, 2.0, 3.0])));
        assert_eq!(s.take_summon(None, 50_000), None, "expired");
        s.votes.insert(1, true);
        assert!(!s.vote_passes(3));
        s.votes.insert(2, true);
        assert!(s.vote_passes(3));
        s.votes.insert(3, false);
        assert!(s.vote_passes(3));
        assert!(!s.vote_passes(4), "two of four is not more than half");
        s.forget(2);
        assert!(!s.vote_passes(3));
    }
}
