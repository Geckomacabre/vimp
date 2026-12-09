//! Hits another player's game saw on a ped we own, applied here (ReVIved-MP's A119, "the joiner
//! reports, the host applies"), and checked afterwards.
//!
//! Our copy on their screen stands a little off from the ped here, so the bullet they fired is
//! not replayed: the damage they report is put into the ped as a bullet fired from one metre
//! away on the shooter's side, owned by the shooter's copy, so the ped reacts the game's way
//! (blood, a flinch, running off or fighting back). [`CHECK_AFTER`] later a ped whose health did
//! not go down by at least half of that is set to it (or killed).

use std::time::{Duration, Instant};

use vimp_client::GameRef;

/// How long after the bullet its effect is looked at.
pub const CHECK_AFTER: Duration = Duration::from_millis(300);
/// How far from the ped the bullet starts (m), toward the shooter.
pub const BULLET_FROM_M: f32 = 1.0;
/// Most checks waiting at once (a burst past this is applied without one).
pub const MAX_CHECKS: usize = 64;

/// Where the bullet starts and where it goes: one metre from the ped (`at`) toward the shooter
/// (`by`), chest high, into the chest. A shooter right on top of the ped (under 0.5 m) gives the
/// same direction from half a metre.
pub fn bullet(at: [f32; 3], by: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let d = [by[0] - at[0], by[1] - at[1]];
    let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
    let (ux, uy) = if len < 0.01 { (0.0, 1.0) } else { (d[0] / len, d[1] / len) };
    let from = [at[0] + ux * BULLET_FROM_M, at[1] + uy * BULLET_FROM_M, at[2] + 0.45];
    (from, [at[0], at[1], at[2] + 0.35])
}

/// What to do once the check is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The bullet (or the game's damage command) did it.
    Landed,
    /// It did not, and the damage is fatal: health to 0.
    Kill,
    /// It did not: health to this.
    Set(i32),
}

/// `before` the hit, `now` after it, `amount` reported; `dead` already.
pub fn verdict(before: i32, now: i32, amount: i32, dead: bool) -> Verdict {
    if dead || now <= before - amount / 2 {
        Verdict::Landed
    } else if before - amount <= 1 {
        Verdict::Kill
    } else {
        Verdict::Set(before - amount)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check {
    pub ped: GameRef,
    pub before: i32,
    pub amount: i32,
    pub killer: GameRef,
    pub at: Instant,
}

/// Hits waiting to be checked.
#[derive(Debug, Default)]
pub struct Checks {
    list: Vec<Check>,
    /// Hits that landed by themselves, and those set by hand (for the log).
    pub landed: u64,
    pub forced: u64,
}

impl Checks {
    /// A hit of `amount` on `ped` (health `before` it). A second hit on a ped still waiting adds
    /// to the first (its health before both is what counts). False when the list is full.
    pub fn add(&mut self, ped: GameRef, before: i32, amount: i32, killer: GameRef, now: Instant) -> bool {
        if let Some(c) = self.list.iter_mut().find(|c| c.ped == ped) {
            c.amount += amount;
            c.killer = killer;
            return true;
        }
        if self.list.len() >= MAX_CHECKS {
            return false;
        }
        self.list.push(Check { ped, before, amount, killer, at: now });
        true
    }

    /// The checks [`CHECK_AFTER`] old or more, taken off the list.
    pub fn due(&mut self, now: Instant) -> Vec<Check> {
        let (due, wait): (Vec<Check>, Vec<Check>) = self.list.drain(..).partition(|c| now.duration_since(c.at) >= CHECK_AFTER);
        self.list = wait;
        due
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bullet_starts_a_metre_off_toward_the_shooter() {
        let (from, to) = bullet([10.0, 0.0, 30.0], [10.0, 25.0, 30.0]);
        assert!((from[0] - 10.0).abs() < 1e-5 && (from[1] - 1.0).abs() < 1e-5 && (from[2] - 30.45).abs() < 1e-5, "{from:?}");
        assert_eq!(to, [10.0, 0.0, 30.35]);
        // Shooter standing on it: still a metre off, not a zero-length shot.
        let (from, _) = bullet([0.0; 3], [0.0; 3]);
        assert!((from[1] - 1.0).abs() < 1e-5, "{from:?}");
    }

    #[test]
    fn verdicts() {
        assert_eq!(verdict(200, 160, 40, false), Verdict::Landed);
        assert_eq!(verdict(200, 180, 40, false), Verdict::Landed, "half of it is enough");
        assert_eq!(verdict(200, 190, 40, false), Verdict::Set(160));
        assert_eq!(verdict(200, 200, 250, false), Verdict::Kill);
        assert_eq!(verdict(200, 200, 40, true), Verdict::Landed, "dead already");
    }

    #[test]
    fn checks_wait_merge_and_fall_due() {
        let t0 = Instant::now();
        let mut c = Checks::default();
        assert!(c.add([1, 1], 200, 30, [7, 7], t0));
        assert!(c.add([1, 1], 170, 20, [8, 8], t0 + Duration::from_millis(100)));
        assert!(c.add([2, 2], 100, 10, [7, 7], t0 + Duration::from_millis(200)));
        assert!(c.due(t0 + Duration::from_millis(299)).is_empty());
        let d = c.due(t0 + CHECK_AFTER);
        assert_eq!(d, vec![Check { ped: [1, 1], before: 200, amount: 50, killer: [8, 8], at: t0 }]);
        assert_eq!(c.due(t0 + Duration::from_secs(1)).len(), 1);
        assert!(c.is_empty());
        for i in 0..MAX_CHECKS as u64 {
            assert!(c.add([10 + i, 0], 100, 1, [0, 0], t0));
        }
        assert!(!c.add([999, 0], 100, 1, [0, 0], t0), "full");
    }
}
