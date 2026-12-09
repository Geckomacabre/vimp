//! What `vimp-ghost` needs to act as a test bot beyond following a player (after ReVIved-MP's
//! bot work, DerpyLeader: B106 soak, B107 replay, B109 vanish, B112 aim and shoot, B113 traffic):
//! a recorded player's track played back in a loop ([`Track`]), shooting bursts ([`Bursts`]) and
//! cars spread along a track ([`spread`]).

use vimp_proto::PlayerState;
use vimp_proto::recording::Row;

use crate::interp::{Sample, lerp_angle};

/// One player's part of a recording, looped.
#[derive(Debug, Clone)]
pub struct Track {
    rows: Vec<Row>,
}

impl Track {
    /// The rows of the player named `name` (any case), else of the first player in it; with
    /// `driving`, only the rows where it sits in a vehicle (a road to drive along).
    pub fn of(rows: &[Row], name: Option<&str>, driving: bool) -> Option<Self> {
        let who = match name {
            Some(n) => rows.iter().find(|r| r.name.eq_ignore_ascii_case(n))?.id,
            None => rows.first()?.id,
        };
        let mut mine: Vec<Row> = rows.iter().filter(|r| r.id == who && (!driving || r.state.vehicle != 0)).cloned().collect();
        mine.sort_by_key(|r| r.ms);
        mine.dedup_by_key(|r| r.ms);
        (mine.len() >= 2).then_some(Self { rows: mine })
    }

    pub fn name(&self) -> &str {
        &self.rows[0].name
    }

    /// How long one loop takes (ms).
    pub fn len_ms(&self) -> u64 {
        self.rows[self.rows.len() - 1].ms - self.rows[0].ms
    }

    /// The model of the first vehicle it sits in.
    pub fn car_model(&self) -> Option<u64> {
        self.rows.iter().map(|r| r.car_model).find(|m| *m != 0)
    }

    /// Where it is `t_ms` into the loop: blended between the rows around then; the vehicle model
    /// (0 on foot) is the earlier row's. A gap in the recording (> 2 s: it was away) is not blended.
    pub fn at(&self, t_ms: u64) -> (PlayerState, u64) {
        let len = self.len_ms().max(1);
        let t = self.rows[0].ms + t_ms % len;
        let i = self.rows.partition_point(|r| r.ms <= t).clamp(1, self.rows.len() - 1);
        let (a, b) = (&self.rows[i - 1], &self.rows[i]);
        let span = b.ms.saturating_sub(a.ms);
        if span == 0 || span > 2000 || a.car_model != b.car_model {
            return (a.state, a.car_model);
        }
        let f = (t.saturating_sub(a.ms)) as f32 / span as f32;
        let mut s = PlayerState::lerp(&a.state, &b.state, f);
        s.heading = lerp_angle(a.state.heading, b.state.heading, f);
        (s, a.car_model)
    }
}

/// Shooting in bursts: `SHOOTING` for [`BURST_MS`] at the start of every `every_ms`.
#[derive(Debug, Clone, Copy)]
pub struct Bursts {
    pub every_ms: u64,
    last: Option<u64>,
}

/// How long one burst holds the trigger (ms).
pub const BURST_MS: u64 = 250;

impl Bursts {
    pub fn new(every_ms: u64) -> Self {
        Self { every_ms: every_ms.max(BURST_MS * 2), last: None }
    }

    /// (firing now, a burst started this call).
    pub fn at(&mut self, now_ms: u64) -> (bool, bool) {
        let start = self.last.is_none_or(|l| now_ms.saturating_sub(l) >= self.every_ms);
        if start {
            self.last = Some(now_ms);
        }
        let firing = self.last.is_some_and(|l| now_ms.saturating_sub(l) < BURST_MS);
        (firing, start)
    }
}

/// Where in a loop of `len_ms` the `i`th of `n` cars starts: evenly apart.
pub fn spread(len_ms: u64, i: usize, n: usize) -> u64 {
    if n == 0 { 0 } else { len_ms * i as u64 / n as u64 }
}

/// A point a little above `at` (chest height), what a bot aims at.
pub fn chest(at: [f32; 3]) -> [f32; 3] {
    [at[0], at[1], at[2] + 0.4]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ms: u64, id: u16, name: &str, x: f32, car: u64) -> Row {
        let state = PlayerState { time_ms: ms as u32, pos: [x, 0.0, 30.0], vehicle: if car == 0 { 0 } else { 9 }, ..Default::default() };
        Row { ms, id, name: name.into(), state, car_model: car }
    }

    #[test]
    fn a_track_is_one_players_rows_played_in_a_loop() {
        let rows = vec![row(0, 1, "Ann", 0.0, 0), row(0, 2, "Bob", 50.0, 0), row(1000, 1, "Ann", 10.0, 0), row(2000, 1, "Ann", 20.0, 7), row(3000, 1, "Ann", 30.0, 7), row(1000, 2, "Bob", 60.0, 0)];
        let t = Track::of(&rows, Some("ann"), false).unwrap();
        assert_eq!((t.name(), t.len_ms(), t.car_model()), ("Ann", 3000, Some(7)));
        assert!((t.at(500).0.pos[0] - 5.0).abs() < 1e-3, "blended");
        assert!((t.at(3500).0.pos[0] - 5.0).abs() < 1e-3, "looped");
        assert_eq!(t.at(1500).1, 0, "on foot until it gets in");
        assert_eq!(t.at(2500).1, 7);
        assert!((t.at(1500).0.pos[0] - 10.0).abs() < 1e-3, "no blending into the car");
        let d = Track::of(&rows, Some("Ann"), true).unwrap();
        assert_eq!(d.len_ms(), 1000, "driving rows only");
        assert_eq!(Track::of(&rows, None, false).unwrap().name(), "Ann");
        assert!(Track::of(&rows, Some("Cid"), false).is_none());
        assert!(Track::of(&rows, Some("Bob"), true).is_none(), "Bob never drove");
    }

    #[test]
    fn bursts_fire_for_a_moment_every_period() {
        let mut b = Bursts::new(1000);
        assert_eq!(b.at(0), (true, true));
        assert_eq!(b.at(100), (true, false));
        assert_eq!(b.at(BURST_MS), (false, false));
        assert_eq!(b.at(999), (false, false));
        assert_eq!(b.at(1000), (true, true));
        assert_eq!((spread(3000, 0, 3), spread(3000, 2, 3), spread(3000, 0, 0)), (0, 2000, 0));
    }
}
