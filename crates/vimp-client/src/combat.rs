//! Combat sync, kept apart from the game so it can be tested (FiveM's model, reimplemented):
//! - the shooter's game decides hits. A replica (another player's ped, or an entity someone else
//!   owns) that loses health here to our ped or vehicle makes a `Damage` message for its owner,
//!   who applies it (FiveM's WEAPON_DAMAGE_EVENT); the replica then follows the owner's health;
//! - weapons in hand, aiming and shots are streamed: the replica holds the weapon, faces where
//!   its player aims and replays each shot as a visual bullet (no damage: the hit is the
//!   shooter's to report);
//! - deaths follow the owner: dead there, killed here; a replica that died here while its owner
//!   lives is remade.
//!
//! Every part can be turned off in vimp.ini (`combat`, `friendly_fire`).

use std::collections::VecDeque;

use crate::game::{Game, GameRef, valid};

/// A drop in a replica's health this soon after one of our shots is ours (ReVIved-MP's A79:
/// the game's own damage record misses many hits, our ammo going down does not).
pub const SHOT_BLAME_MS: u64 = 1500;
/// A drop this soon after a car we drive passed close is ours: a ram or a run-over, which the
/// game's damage record does not tie to our ped.
pub const RAM_BLAME_MS: u64 = 1000;
/// How close (centre to centre, m) that car must have come, and how fast it must have moved
/// (m/s) for it to count.
pub const RAM_RANGE_M: f32 = 6.0;
pub const RAM_MIN_SPEED: f32 = 2.0;
/// Hits on one replica are summed this long before they go to its owner (A79: one message, not
/// one per pellet).
pub const HIT_SUM_MS: u64 = 200;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatConfig {
    /// Weapons in hand, aiming and shots are sent and shown.
    pub combat: bool,
    /// Damage to other players and to entities others own is sent to them; theirs is applied.
    pub friendly_fire: bool,
    /// Most shots sent a second (a full-auto weapon at 60 fps would send 60).
    pub max_shots_per_s: u32,
    /// A replica dead here while its owner is alive is remade after this long (ms).
    pub respawn_ms: u64,
}

impl Default for CombatConfig {
    fn default() -> Self {
        Self { combat: true, friendly_fire: true, max_shots_per_s: 20, respawn_ms: 1500 }
    }
}

/// GTA's heading (radians, 0 north, counter-clockwise) from `from` toward `to`.
pub fn heading_to(from: [f32; 3], to: [f32; 3]) -> f32 {
    (-(to[0] - from[0])).atan2(to[1] - from[1])
}

/// The unit direction of a GTA camera rotation (pitch, _, yaw in radians).
pub fn direction(pitch: f32, yaw: f32) -> [f32; 3] {
    [-yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()]
}

/// Where a replica's shot starts: chest height, a little ahead toward the target (so the bullet
/// does not start inside the replica).
pub fn muzzle(ped_pos: [f32; 3], to: [f32; 3]) -> [f32; 3] {
    let from = [ped_pos[0], ped_pos[1], ped_pos[2] + 0.5];
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 0.01 {
        return from;
    }
    let k = 0.8 / len;
    [from[0] + d[0] * k, from[1] + d[1] * k, from[2] + d[2] * k]
}

/// What did the damage we report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cause {
    /// Our weapon (or fists): sent with the weapon in hand.
    #[default]
    Weapon,
    /// The car we drive: sent with no weapon (0).
    Car,
}

/// Car hits logged so far ([`log_ram`]).
static RAMS_LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A log line for the first 8 damage reports a car made, with whether the game's damage record
/// named us too (if it never does, the record was why car damage didn't reach the others).
pub fn log_ram(victim: &str, out: &Outcome) -> Option<String> {
    if out.cause != Cause::Car || RAMS_LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 8 {
        return None;
    }
    let d = out.damage?;
    Some(format!("vimp: ram: {d} damage to {victim} (damage record named us: {})", if out.recorded { "yes" } else { "no" }))
}

/// What became of a replica this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Outcome {
    /// Damage we did to it, to send to its owner (summed over [`HIT_SUM_MS`]).
    pub damage: Option<u16>,
    /// What did most of it.
    pub cause: Cause,
    /// The game's damage record named our ped or car for some of it.
    pub recorded: bool,
    /// Remake it (dead here, alive at its owner's).
    pub respawn: bool,
}

/// What the local player did lately that can hurt a replica: its ped, the car it drives, when it
/// last fired and where that car went in the last [`RAM_BLAME_MS`].
#[derive(Debug, Clone, Default)]
pub struct Blame {
    pub ped: GameRef,
    pub vehicle: Option<GameRef>,
    shot_ms: Option<u64>,
    /// (time, centre) of the car we drive, while it moved at [`RAM_MIN_SPEED`] or more.
    trail: VecDeque<(u64, [f32; 3])>,
}

impl Blame {
    /// This frame's local player: its ped, whether it fired, and the car it drives (driver's
    /// seat only, so passengers do not report the same ram) with its centre and speed.
    pub fn note(&mut self, now_ms: u64, ped: GameRef, vehicle: Option<GameRef>, shooting: bool, driving: Option<([f32; 3], f32)>) {
        self.ped = ped;
        self.vehicle = vehicle;
        if shooting {
            self.shot_ms = Some(now_ms);
        }
        if let Some((at, speed)) = driving
            && speed >= RAM_MIN_SPEED
        {
            self.trail.push_back((now_ms, at));
        }
        while self.trail.front().is_some_and(|&(t, _)| now_ms.saturating_sub(t) > RAM_BLAME_MS) {
            self.trail.pop_front();
        }
        // A frame rate of hundreds stays bounded.
        while self.trail.len() > 256 {
            self.trail.pop_front();
        }
    }

    /// We fired in the last [`SHOT_BLAME_MS`].
    pub fn shot_lately(&self, now_ms: u64) -> bool {
        self.shot_ms.is_some_and(|t| now_ms.saturating_sub(t) <= SHOT_BLAME_MS)
    }

    /// A car we drive passed within [`RAM_RANGE_M`] of `at`, moving, in the last [`RAM_BLAME_MS`].
    pub fn rammed(&self, at: [f32; 3], now_ms: u64) -> bool {
        self.trail.iter().any(|&(t, p)| {
            let d = [p[0] - at[0], p[1] - at[1], p[2] - at[2]];
            now_ms.saturating_sub(t) <= RAM_BLAME_MS && d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= RAM_RANGE_M * RAM_RANGE_M
        })
    }
}

/// A replica's health as we last left it, and its owner's.
#[derive(Debug, Clone, Copy, Default)]
pub struct HealthTrack {
    /// Its health here after our last look.
    expected: Option<i32>,
    /// The owner's health last applied here.
    applied: Option<i32>,
    dead_since: Option<u64>,
    /// Damage of ours not sent yet, since when, and whether a car did most of it.
    owed: u32,
    owed_since: Option<u64>,
    owed_by_car: u32,
    owed_recorded: bool,
}

impl HealthTrack {
    /// One frame for replica `e`: damage we did (see [`Blame`]), the owner's health
    /// (`owner_health`, 0 unknown) and death (`owner_dead`) applied.
    ///
    /// A79 (ReVIved-MP): a drop here is ours when the game says our ped or car did it, when we
    /// fired in the last 1.5 s, or (ours) when the car we drive just passed close. Either way the
    /// replica's health is put back, so it dies when its owner says so and not before.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, g: &mut dyn Game, cfg: &CombatConfig, e: GameRef, me: &Blame, owner_health: i32, owner_dead: bool, now_ms: u64) -> Outcome {
        let mut out = Outcome::default();
        let mut here = g.health(e);
        if let (Some(h), Some(exp)) = (here, self.expected)
            && h < exp
        {
            let by_ped = valid(me.ped) && g.damaged_by(e, me.ped);
            let by_car = me.vehicle.is_some_and(|v| valid(v) && g.damaged_by(e, v));
            let rammed = !by_ped && (by_car || g.entity_pos(e).is_some_and(|at| me.rammed(at, now_ms)));
            let ours = by_ped || rammed || me.shot_lately(now_ms);
            if ours && cfg.friendly_fire {
                let d = (exp - h).max(1) as u32;
                self.owed = self.owed.saturating_add(d);
                if rammed && !me.shot_lately(now_ms) {
                    self.owed_by_car = self.owed_by_car.saturating_add(d);
                }
                self.owed_recorded |= by_ped || by_car;
                self.owed_since.get_or_insert(now_ms);
            }
            g.clear_damage(e);
            // Put back while it lives here and there: its owner's health comes in the stream.
            if !owner_dead && !g.is_dead(e) {
                g.set_health(e, exp, [0, 0]);
                here = Some(exp);
            }
        }
        if let Some(since) = self.owed_since
            && now_ms.saturating_sub(since) >= HIT_SUM_MS
        {
            out.damage = Some(self.owed.clamp(1, u32::from(u16::MAX)) as u16);
            out.cause = if self.owed_by_car * 2 > self.owed { Cause::Car } else { Cause::Weapon };
            out.recorded = self.owed_recorded;
            self.owed = 0;
            self.owed_by_car = 0;
            self.owed_recorded = false;
            self.owed_since = None;
        }
        self.expected = here;
        // The owner's health, when it changes (alive only: death is below).
        if owner_health > 0 && !owner_dead && self.applied != Some(owner_health) {
            self.applied = Some(owner_health);
            if here.is_some_and(|h| h != owner_health) && !g.is_dead(e) {
                g.set_health(e, owner_health, [0, 0]);
                self.expected = Some(owner_health);
            }
        }
        let dead_here = g.is_dead(e);
        if owner_dead {
            self.dead_since = None;
            if !dead_here {
                g.set_health(e, 0, [0, 0]);
                self.expected = Some(0);
            }
            self.applied = None;
        } else if dead_here {
            let since = *self.dead_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) >= cfg.respawn_ms {
                out.respawn = true;
                *self = Self::default();
            }
        } else {
            self.dead_since = None;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stub::StubGame;
    use vimp_proto::EntityKind;

    #[test]
    fn headings_and_directions() {
        use std::f32::consts::FRAC_PI_2;
        assert!(heading_to([0.0; 3], [0.0, 10.0, 0.0]).abs() < 1e-6, "north is 0");
        assert!((heading_to([0.0; 3], [-10.0, 0.0, 0.0]) - FRAC_PI_2).abs() < 1e-6, "west is +90");
        let d = direction(0.0, FRAC_PI_2);
        assert!((d[0] + 1.0).abs() < 1e-6 && d[1].abs() < 1e-6, "yaw 90 looks west: {d:?}");
        let m = muzzle([0.0, 0.0, 0.0], [0.0, 10.0, 0.5]);
        assert!((m[1] - 0.8).abs() < 1e-5 && (m[2] - 0.5).abs() < 1e-5, "{m:?}");
    }

    fn me(g: &StubGame) -> Blame {
        Blame { ped: g.player.unwrap(), ..Blame::default() }
    }

    #[test]
    fn damage_is_reported_and_health_follows_the_owner() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let me = me(&g);
        let rep = g.make(EntityKind::Ped, 2, [5.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        assert_eq!(t.update(&mut g, &cfg, rep, &me, 200, false, 0), Outcome::default());
        // We shoot it twice: 40 + 15, summed and sent once HIT_SUM_MS has passed; its health is
        // put back meanwhile (it dies when its owner says so).
        g.hurt(rep, 40, me.ped);
        assert_eq!(t.update(&mut g, &cfg, rep, &me, 200, false, 10).damage, None);
        assert_eq!(g.entities[&rep].health, 200);
        g.hurt(rep, 15, me.ped);
        assert_eq!(t.update(&mut g, &cfg, rep, &me, 200, false, 100).damage, None);
        let out = t.update(&mut g, &cfg, rep, &me, 200, false, 10 + HIT_SUM_MS);
        assert_eq!((out.damage, out.cause), (Some(55), Cause::Weapon));
        // Someone else hurts it, and we have not fired: not ours to report, put back all the same.
        let other = g.make(EntityKind::Ped, 3, [9.0, 0.0, 0.0], 0.0);
        g.hurt(rep, 10, other);
        assert_eq!(t.update(&mut g, &cfg, rep, &me, 200, false, 400).damage, None);
        assert_eq!(t.update(&mut g, &cfg, rep, &me, 200, false, 400 + HIT_SUM_MS).damage, None);
        assert_eq!(g.entities[&rep].health, 200);
        // The owner says 160: applied here.
        t.update(&mut g, &cfg, rep, &me, 160, false, 1000);
        assert_eq!(g.entities[&rep].health, 160);
        // Friendly fire off: nothing sent.
        let off = CombatConfig { friendly_fire: false, ..cfg };
        g.hurt(rep, 5, me.ped);
        t.update(&mut g, &off, rep, &me, 160, false, 1100);
        assert_eq!(t.update(&mut g, &off, rep, &me, 160, false, 1100 + HIT_SUM_MS).damage, None);
        // The owner dies: killed here. Alive again later but dead here: remade after a while.
        t.update(&mut g, &cfg, rep, &me, 0, true, 2000);
        assert!(g.entities[&rep].health <= 0);
        assert!(!t.update(&mut g, &cfg, rep, &me, 200, false, 2010).respawn);
        assert!(t.update(&mut g, &cfg, rep, &me, 200, false, 2010 + cfg.respawn_ms).respawn);
    }

    #[test]
    fn a_drop_soon_after_our_shot_is_ours() {
        // The game's damage record says nothing (a bullet it did not tie to us), but we fired.
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut me = me(&g);
        let rep = g.make(EntityKind::Ped, 2, [5.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, &me, 200, false, 0);
        me.note(100, me.ped, None, true, None);
        g.hurt(rep, 30, [0, 0]);
        t.update(&mut g, &cfg, rep, &me, 200, false, 100 + SHOT_BLAME_MS);
        assert_eq!(t.update(&mut g, &cfg, rep, &me, 200, false, 100 + SHOT_BLAME_MS + HIT_SUM_MS).damage, Some(30));
        // Long after the shot: not ours.
        g.hurt(rep, 30, [0, 0]);
        let late = 200 + SHOT_BLAME_MS + HIT_SUM_MS;
        t.update(&mut g, &cfg, rep, &me, 200, false, late);
        assert_eq!(t.update(&mut g, &cfg, rep, &me, 200, false, late + HIT_SUM_MS).damage, None);
    }

    #[test]
    fn a_car_we_drive_past_a_copy_is_a_ram() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut me = me(&g);
        let car = g.make(EntityKind::Vehicle, 9, [0.0; 3], 0.0);
        let rep = g.make(EntityKind::Ped, 2, [20.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, &me, 200, false, 0);
        // Driving at 15 m/s toward it; within 6 m at 1000 ms; its health drops (the game records
        // nobody) a little later.
        for (ms, x) in [(0u64, 5.0f32), (500, 12.0), (1000, 16.0)] {
            me.note(ms, me.ped, Some(car), false, Some(([x, 0.0, 0.0], 15.0)));
        }
        g.hurt(rep, 120, [0, 0]);
        t.update(&mut g, &cfg, rep, &me, 200, false, 1300);
        let out = t.update(&mut g, &cfg, rep, &me, 200, false, 1300 + HIT_SUM_MS);
        assert_eq!((out.damage, out.cause, out.recorded), (Some(120), Cause::Car, false));
        assert_eq!(log_ram("entity 5", &out).as_deref(), Some("vimp: ram: 120 damage to entity 5 (damage record named us: no)"));
        // Too slow (parked beside it): no trail, not ours.
        let mut parked = Blame { ped: me.ped, ..Blame::default() };
        parked.note(5000, me.ped, Some(car), false, Some(([19.0, 0.0, 0.0], 0.5)));
        assert!(!parked.rammed([20.0, 0.0, 0.0], 5000));
        // Passed by long ago, or far off: not ours either.
        assert!(!me.rammed([20.0, 0.0, 0.0], 1000 + RAM_BLAME_MS + 1));
        assert!(!me.rammed([40.0, 0.0, 0.0], 1000));
    }
}
