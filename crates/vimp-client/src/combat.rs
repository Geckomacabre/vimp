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

/// A drop in a replica's health this soon after one of our shots, along that shot's line, is ours
/// (ReVIved-MP's A79: the game's own damage record misses many hits, our ammo going down does not).
pub const SHOT_BLAME_MS: u64 = 1500;
/// How near (m, from its centre) a shot's line must pass a replica for a drop on it to be ours,
/// and how far along it a shot reaches. Generous: the aim is read a few times a second, from
/// the camera, and a car is 5 m long. A car or ped beside the one we shot (an explosion, a
/// crash it caused) is not on the line, so not ours (2026-12-09: a guest shot a traffic car
/// and the host's own car, reported hurt by the guest, blew up).
pub const SHOT_NEAR_M: f32 = 3.0;
pub const SHOT_RANGE_M: f32 = 300.0;
/// A drop this soon after a car we drive passed close is ours: a ram or a run-over, which the
/// game's damage record does not tie to our ped.
pub const RAM_BLAME_MS: u64 = 1000;
/// How close (centre to centre, m) that car must have come, and how fast it must have moved
/// (m/s) for it to count.
pub const RAM_RANGE_M: f32 = 6.0;
pub const RAM_MIN_SPEED: f32 = 2.0;
/// A ped copy this close to our ped on foot, with fists or a melee weapon in hand, that loses
/// health was hit by us (the game's damage record often misses melee on copies).
pub const MELEE_REACH_M: f32 = 2.5;
/// Hits on one replica are summed this long before they go to its owner (A79: one message, not
/// one per pellet).
pub const HIT_SUM_MS: u64 = 200;
/// A replica whose health does not follow its owner's is set again this often (a set the game
/// refused or undid).
pub const MIRROR_RETRY_MS: u64 = 500;

/// Fists and melee weapons (the game's weapon hashes): hits with these fire no bullet.
pub const MELEE_WEAPONS: &[u32] = &[
    0,
    0x5595_784F, // unarmed, as this game reads it
    0xA271_9263, // unarmed
    0x29E4_8687, // bat
    0xA856_495A, // bat (metal)
    0xE957_8D10, // brass knuckles
    0xD39B_ACD9, // crowbar
    0x673F_E88A, // golf club
    0xDFD9_E0BA, // hammer
    0x6B99_2EEE, // knife
    0x1F1A_340C, // knife (fillet)
    0x8D61_85FC, // knife (fixed blade)
    0x3DEF_9F33, // knife (switchblade)
    0x3BB4_EDF6, // lady hammer
    0xED6E_6008, // machete
    0xE107_D85A, // pipe wrench
    0x25DC_BACC, // pool cue
    0x44B3_E022, // spade
    0xF575_FF13, // switchblade
];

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

/// The local player's shot this frame: from its muzzle to its aim point (straight ahead along
/// its heading when it has none).
pub fn shot_line(pos: [f32; 3], heading: f32, aim: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let to = if aim == [0.0; 3] {
        let d = direction(0.0, heading);
        [pos[0] + d[0] * 30.0, pos[1] + d[1] * 30.0, pos[2] + 0.5]
    } else {
        aim
    };
    (muzzle(pos, to), to)
}

/// Whether the line from `from` through `to` (on to [`SHOT_RANGE_M`]) passes within `near` of `at`.
pub fn line_passes(from: [f32; 3], to: [f32; 3], at: [f32; 3], near: f32) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 0.01 {
        return false;
    }
    let u = [d[0] / len, d[1] / len, d[2] / len];
    let v = [at[0] - from[0], at[1] - from[1], at[2] - from[2]];
    let t = v[0] * u[0] + v[1] * u[1] + v[2] * u[2];
    if !(-near..=SHOT_RANGE_M).contains(&t) {
        return false;
    }
    let p = [v[0] - u[0] * t, v[1] - u[1] * t, v[2] - u[2] * t];
    p[0] * p[0] + p[1] * p[1] + p[2] * p[2] <= near * near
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

/// Damage reports logged so far ([`log_report`]).
static REPORTS_LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A log line for the first 16 damage reports made, then every power of two: what did it and
/// whether the game's damage record named us too.
pub fn log_report(victim: &str, out: &Outcome) -> Option<String> {
    let d = out.damage?;
    let n = REPORTS_LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n > 16 && !n.is_power_of_two() {
        return None;
    }
    let what = if out.cause == Cause::Car { "ram" } else { "hit" };
    Some(format!("vimp: {what}: {d} damage to {victim} (damage record named us: {}; report {n})", if out.recorded { "yes" } else { "no" }))
}

/// Owner's health sets that did not hold, told so far ([`tell_unheld`]).
static UNHELD_TOLD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether to log this owner's-health set that did not hold: the first 8, then every power of two.
pub fn tell_unheld() -> bool {
    let n = UNHELD_TOLD.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    n <= 8 || n.is_power_of_two()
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
    /// Its owner's health was set on it and did not hold.
    pub unheld: bool,
}

/// This frame's local player, as [`Blame::note`] takes it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Me {
    pub ped: GameRef,
    pub pos: [f32; 3],
    /// The weapon in hand (0 none).
    pub weapon: u32,
    /// The vehicle it sits in.
    pub vehicle: Option<GameRef>,
    /// Its shot this frame (from, to: [`shot_line`]), if it fired.
    pub shot: Option<([f32; 3], [f32; 3])>,
    /// The car it drives (driver's seat only, so passengers do not report the same ram): its
    /// centre and speed.
    pub driving: Option<([f32; 3], f32)>,
}

/// What the local player did lately that can hurt a replica: its ped, the car it drives, its
/// shots of the last [`SHOT_BLAME_MS`] and where that car went in the last [`RAM_BLAME_MS`].
#[derive(Debug, Clone, Default)]
pub struct Blame {
    pub ped: GameRef,
    pub vehicle: Option<GameRef>,
    pos: [f32; 3],
    weapon: u32,
    /// (time, from, to) of our shots.
    shots: VecDeque<(u64, [f32; 3], [f32; 3])>,
    /// (time, centre) of the car we drive, while it moved at [`RAM_MIN_SPEED`] or more.
    trail: VecDeque<(u64, [f32; 3])>,
}

impl Blame {
    /// This frame's local player.
    pub fn note(&mut self, now_ms: u64, me: &Me) {
        self.ped = me.ped;
        self.vehicle = me.vehicle;
        self.pos = me.pos;
        self.weapon = me.weapon;
        if let Some((from, to)) = me.shot {
            self.shots.push_back((now_ms, from, to));
        }
        while self.shots.front().is_some_and(|&(t, ..)| now_ms.saturating_sub(t) > SHOT_BLAME_MS) {
            self.shots.pop_front();
        }
        if let Some((at, speed)) = me.driving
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
        while self.shots.len() > 256 {
            self.shots.pop_front();
        }
    }

    /// We fired in the last [`SHOT_BLAME_MS`].
    pub fn shot_lately(&self, now_ms: u64) -> bool {
        self.shots.back().is_some_and(|&(t, ..)| now_ms.saturating_sub(t) <= SHOT_BLAME_MS)
    }

    /// One of our shots of the last [`SHOT_BLAME_MS`] went at `at` (its line passed within
    /// [`SHOT_NEAR_M`]).
    pub fn shot_at(&self, at: [f32; 3], now_ms: u64) -> bool {
        self.shots.iter().any(|&(t, from, to)| now_ms.saturating_sub(t) <= SHOT_BLAME_MS && line_passes(from, to, at, SHOT_NEAR_M))
    }

    /// Our ped, on foot with fists or a melee weapon, is within [`MELEE_REACH_M`] of `at`.
    pub fn within_reach(&self, at: [f32; 3]) -> bool {
        let d = [self.pos[0] - at[0], self.pos[1] - at[1], self.pos[2] - at[2]];
        valid(self.ped) && self.vehicle.is_none() && MELEE_WEAPONS.contains(&self.weapon) && d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= MELEE_REACH_M * MELEE_REACH_M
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
    /// Its health here after our last look (as read back, not as asked for).
    expected: Option<i32>,
    /// The owner's health last set here, and when it may be set again if it did not hold.
    applied: Option<i32>,
    retry_ms: u64,
    dead_since: Option<u64>,
    /// Damage of ours not sent yet, since when, and whether a car did most of it.
    owed: u32,
    owed_since: Option<u64>,
    owed_by_car: u32,
    owed_recorded: bool,
}

impl HealthTrack {
    /// One frame for replica `e` (a vehicle or not): damage we did (see [`Blame`]), the owner's
    /// health (`owner_health`, 0 unknown) and death (`owner_dead`) applied.
    ///
    /// A79 (ReVIved-MP), narrowed to the entity hit: a drop here is ours when one of our shots
    /// went at it, when it is a ped and the game says our ped did it or it was within our reach,
    /// or when the car we drive hit it or just passed close. Anything else (an explosion beside
    /// it, its own fall, the game's people) is not ours to report. Either way the replica's health
    /// is put back, so it dies when its owner says so and not before, and follows its owner's.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, g: &mut dyn Game, cfg: &CombatConfig, e: GameRef, vehicle: bool, me: &Blame, owner_health: i32, owner_dead: bool, now_ms: u64) -> Outcome {
        let mut out = Outcome::default();
        let mut here = g.health(e);
        if let (Some(h), Some(exp)) = (here, self.expected)
            && h < exp
        {
            let by_ped = valid(me.ped) && g.damaged_by(e, me.ped);
            let by_car = me.vehicle.is_some_and(|v| valid(v) && g.damaged_by(e, v));
            let at = g.entity_pos(e);
            let shot = at.is_some_and(|p| me.shot_at(p, now_ms));
            // A car's damage record names whoever set off an explosion beside it: on its own, not
            // enough for a car (the shot must have gone at it, or the hand been on it).
            let close = at.is_some_and(|p| me.within_reach(p));
            let weapon = shot || (by_ped && (!vehicle || close)) || (close && !vehicle);
            let rammed = !weapon && (by_car || at.is_some_and(|p| me.rammed(p, now_ms)));
            // A car copy wrecked here while its owner's lives: its death is its owner's to decide.
            // Only our shots at it count (a crash is played in its owner's game too, and a copy
            // pushed into place can take far more than the car did: 2026-12-09, 1433 reported for
            // a crash and the owner's car blew up).
            let wrecked = vehicle && !owner_dead && g.is_dead(e) && !shot;
            if (weapon || rammed) && !wrecked && cfg.friendly_fire {
                let d = (exp - h).max(1) as u32;
                self.owed = self.owed.saturating_add(d);
                if rammed {
                    self.owed_by_car = self.owed_by_car.saturating_add(d);
                }
                self.owed_recorded |= by_ped || by_car;
                self.owed_since.get_or_insert(now_ms);
            }
            g.clear_damage(e);
            // Put back while it lives here and there: its owner's health comes in the stream.
            if !owner_dead && !g.is_dead(e) {
                g.set_health(e, exp, [0, 0]);
                // As it is now: a set the game refused leaves the drop, which is not counted
                // again next frame (2026-12-09: a copy whose health could not be set had the same
                // drop reported every frame while a car was near, and its player was killed).
                here = g.health(e);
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
        // The owner's health (alive only: death is below), set when it changes and again while
        // this one differs (a set refused or undone: 2026-12-09, a copy at 130 while its player
        // had 93, a car at 518 while its owner's had 903).
        if owner_health > 0
            && !owner_dead
            && here.is_some_and(|h| h != owner_health)
            && (self.applied != Some(owner_health) || now_ms >= self.retry_ms)
            && !g.is_dead(e)
        {
            self.applied = Some(owner_health);
            self.retry_ms = now_ms + MIRROR_RETRY_MS;
            g.set_health(e, owner_health, [0, 0]);
            let now = g.health(e);
            out.unheld = now.is_some_and(|h| h != owner_health);
            // Never above the owner's: a set that lands late must not make its owner's own loss
            // read as a drop of ours.
            here = now.map(|h| h.min(owner_health));
        }
        self.expected = here;
        let dead_here = g.is_dead(e);
        if owner_dead {
            self.dead_since = None;
            if !dead_here {
                g.set_health(e, 0, [0, 0]);
                self.expected = g.health(e);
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
        let mut b = Blame::default();
        b.note(0, &Me { ped: g.player.unwrap(), pos: [0.0; 3], weapon: PISTOL, ..Me::default() });
        b
    }

    const PISTOL: u32 = 0x1B06_D571;

    #[test]
    fn damage_is_reported_and_health_follows_the_owner() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let me = me(&g);
        let rep = g.make(EntityKind::Ped, 2, [5.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 0), Outcome::default());
        // We shoot it twice: 40 + 15, summed and sent once HIT_SUM_MS has passed; its health is
        // put back meanwhile (it dies when its owner says so).
        g.hurt(rep, 40, me.ped);
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 10).damage, None);
        assert_eq!(g.entities[&rep].health, 200);
        g.hurt(rep, 15, me.ped);
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 100).damage, None);
        let out = t.update(&mut g, &cfg, rep, false, &me, 200, false, 10 + HIT_SUM_MS);
        assert_eq!((out.damage, out.cause), (Some(55), Cause::Weapon));
        // Someone else hurts it, and we have not fired: not ours to report, put back all the same.
        let other = g.make(EntityKind::Ped, 3, [9.0, 0.0, 0.0], 0.0);
        g.hurt(rep, 10, other);
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 400).damage, None);
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 400 + HIT_SUM_MS).damage, None);
        assert_eq!(g.entities[&rep].health, 200);
        // The owner says 160: applied here.
        t.update(&mut g, &cfg, rep, false, &me, 160, false, 1000);
        assert_eq!(g.entities[&rep].health, 160);
        // Friendly fire off: nothing sent.
        let off = CombatConfig { friendly_fire: false, ..cfg };
        g.hurt(rep, 5, me.ped);
        t.update(&mut g, &off, rep, false, &me, 160, false, 1100);
        assert_eq!(t.update(&mut g, &off, rep, false, &me, 160, false, 1100 + HIT_SUM_MS).damage, None);
        // The owner dies: killed here. Alive again later but dead here: remade after a while.
        t.update(&mut g, &cfg, rep, false, &me, 0, true, 2000);
        assert!(g.entities[&rep].health <= 0);
        assert!(!t.update(&mut g, &cfg, rep, false, &me, 200, false, 2010).respawn);
        assert!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 2010 + cfg.respawn_ms).respawn);
    }

    #[test]
    fn a_drop_soon_after_our_shot_at_it_is_ours() {
        // The game's damage record says nothing (a bullet it did not tie to us), but we fired
        // at it.
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut me = me(&g);
        let rep = g.make(EntityKind::Ped, 2, [5.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, false, &me, 200, false, 0);
        let at_it = shot_line([0.0; 3], 0.0, [5.0, 0.0, 0.5]);
        me.note(100, &Me { ped: me.ped, weapon: PISTOL, shot: Some(at_it), ..Me::default() });
        g.hurt(rep, 30, [0, 0]);
        t.update(&mut g, &cfg, rep, false, &me, 200, false, 100 + SHOT_BLAME_MS);
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 100 + SHOT_BLAME_MS + HIT_SUM_MS).damage, Some(30));
        // Long after the shot: not ours.
        g.hurt(rep, 30, [0, 0]);
        let late = 200 + SHOT_BLAME_MS + HIT_SUM_MS;
        t.update(&mut g, &cfg, rep, false, &me, 200, false, late);
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, late + HIT_SUM_MS).damage, None);
    }

    /// 2026-12-09: the guest shot a traffic car; the host's car beside it, hurt in the guest's
    /// game, was reported as the guest's damage and blew up in the host's. A drop on a replica our
    /// shot did not go at is not ours, even when the game's record names us (an explosion we set
    /// off); on a car we shot at, it is.
    #[test]
    fn a_shot_at_something_else_hurts_no_replica() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut me = me(&g);
        let traffic = [20.0, 0.0, 0.0];
        let car = g.make(EntityKind::Vehicle, 2, [20.0, 8.0, 0.0], 0.0);
        g.entities.get_mut(&car).unwrap().health = 1000;
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, car, true, &me, 1000, false, 0);
        for ms in [100u64, 150, 200] {
            me.note(ms, &Me { ped: me.ped, weapon: PISTOL, shot: Some(shot_line([0.0; 3], 0.0, traffic)), ..Me::default() });
        }
        // The traffic car blows up: the replica beside it loses all, the record naming us.
        g.hurt(car, 1400, me.ped);
        t.update(&mut g, &cfg, car, true, &me, 1000, false, 250);
        assert_eq!(t.update(&mut g, &cfg, car, true, &me, 1000, false, 250 + HIT_SUM_MS).damage, None, "not ours");
        // A shot at the replica itself: ours.
        let mut g = StubGame::new(1, [0.0; 3]);
        let car = g.make(EntityKind::Vehicle, 2, [20.0, 8.0, 0.0], 0.0);
        g.entities.get_mut(&car).unwrap().health = 1000;
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, car, true, &me, 1000, false, 0);
        me.note(300, &Me { ped: me.ped, weapon: PISTOL, shot: Some(shot_line([0.0; 3], 0.0, [21.0, 8.5, 0.5])), ..Me::default() });
        g.hurt(car, 60, me.ped);
        t.update(&mut g, &cfg, car, true, &me, 1000, false, 350);
        assert_eq!(t.update(&mut g, &cfg, car, true, &me, 1000, false, 350 + HIT_SUM_MS).damage, Some(60));
        assert!(line_passes([0.0; 3], [10.0, 0.0, 0.0], [25.0, 2.0, 0.0], SHOT_NEAR_M), "on along the line");
        assert!(!line_passes([0.0; 3], [10.0, 0.0, 0.0], [-5.0, 0.0, 0.0], SHOT_NEAR_M), "not behind the shooter");
    }

    /// 2026-12-09: a copy whose health the game would not set (a ped without its health part)
    /// kept its drop, and the same drop was reported every frame while the guest's car was near:
    /// its player was killed three times. Once, now; and the owner's health is set again until it
    /// holds.
    #[test]
    fn a_drop_that_cannot_be_put_back_is_reported_once() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut me = me(&g);
        let car = g.make(EntityKind::Vehicle, 9, [0.0; 3], 0.0);
        let rep = g.make(EntityKind::Ped, 2, [3.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, false, &me, 200, false, 0);
        g.no_set_health.insert(rep);
        g.hurt(rep, 70, [0, 0]);
        let mut sent = 0u32;
        for ms in (100..2000).step_by(50) {
            me.note(ms, &Me { ped: me.ped, vehicle: Some(car), driving: Some(([2.0, 0.0, 0.0], 8.0)), ..Me::default() });
            if let Some(d) = t.update(&mut g, &cfg, rep, false, &me, 200, false, ms).damage {
                sent += u32::from(d);
            }
        }
        assert_eq!(sent, 70, "once");
        // Its player's health is 160 now; the set is refused a while, then holds.
        let mut sets = 0;
        for ms in (2000..4000).step_by(50) {
            if ms == 3000 {
                g.no_set_health.remove(&rep);
            }
            let before = g.entities[&rep].health;
            t.update(&mut g, &cfg, rep, false, &me, 160, false, ms);
            sets += u32::from(before != g.entities[&rep].health);
        }
        assert_eq!(g.entities[&rep].health, 160, "set again until it held");
        assert_eq!(sets, 1);
    }

    /// A car copy wrecked here by a crash, its owner's car alive: nothing sent (the crash is
    /// played in its owner's game too). Our shot at it that wrecks it: sent.
    #[test]
    fn a_car_copy_wrecked_here_by_a_crash_is_not_reported() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut me = me(&g);
        let mine = g.make(EntityKind::Vehicle, 9, [0.0; 3], 0.0);
        let rep = g.make(EntityKind::Vehicle, 2, [3.0, 0.0, 0.0], 0.0);
        g.entities.get_mut(&rep).unwrap().health = 1000;
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, true, &me, 1000, false, 0);
        me.note(50, &Me { ped: me.ped, vehicle: Some(mine), driving: Some(([1.0, 0.0, 0.0], 12.0)), ..Me::default() });
        g.hurt(rep, 1433, mine);
        t.update(&mut g, &cfg, rep, true, &me, 1000, false, 100);
        assert_eq!(t.update(&mut g, &cfg, rep, true, &me, 1000, false, 100 + HIT_SUM_MS).damage, None);
        let rep = g.make(EntityKind::Vehicle, 2, [20.0, 0.0, 0.0], 0.0);
        g.entities.get_mut(&rep).unwrap().health = 1000;
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, true, &me, 1000, false, 1000);
        me.note(1050, &Me { ped: me.ped, weapon: PISTOL, shot: Some(shot_line([0.0; 3], 0.0, [20.0, 0.0, 0.5])), ..Me::default() });
        g.hurt(rep, 1000, me.ped);
        t.update(&mut g, &cfg, rep, true, &me, 1000, false, 1100);
        assert_eq!(t.update(&mut g, &cfg, rep, true, &me, 1000, false, 1100 + HIT_SUM_MS).damage, Some(1000));
    }

    #[test]
    fn a_car_we_drive_past_a_copy_is_a_ram() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let mut me = me(&g);
        let car = g.make(EntityKind::Vehicle, 9, [0.0; 3], 0.0);
        let rep = g.make(EntityKind::Ped, 2, [20.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, false, &me, 200, false, 0);
        // Driving at 15 m/s toward it; within 6 m at 1000 ms; its health drops (the game records
        // nobody) a little later.
        for (ms, x) in [(0u64, 5.0f32), (500, 12.0), (1000, 16.0)] {
            me.note(ms, &Me { ped: me.ped, pos: [x, 0.0, 0.0], vehicle: Some(car), driving: Some(([x, 0.0, 0.0], 15.0)), ..Me::default() });
        }
        g.hurt(rep, 120, [0, 0]);
        t.update(&mut g, &cfg, rep, false, &me, 200, false, 1300);
        let out = t.update(&mut g, &cfg, rep, false, &me, 200, false, 1300 + HIT_SUM_MS);
        assert_eq!((out.damage, out.cause, out.recorded), (Some(120), Cause::Car, false));
        assert!(log_report("entity 5", &out).is_some_and(|l| l.starts_with("vimp: ram: 120 damage to entity 5 (damage record named us: no")));
        // Too slow (parked beside it): no trail, not ours.
        let mut parked = Blame::default();
        parked.note(5000, &Me { ped: me.ped, vehicle: Some(car), driving: Some(([19.0, 0.0, 0.0], 0.5)), ..Me::default() });
        assert!(!parked.rammed([20.0, 0.0, 0.0], 5000));
        // Passed by long ago, or far off: not ours either.
        assert!(!me.rammed([20.0, 0.0, 0.0], 1000 + RAM_BLAME_MS + 1));
        assert!(!me.rammed([40.0, 0.0, 0.0], 1000));
    }

    /// A punch: no shot, and the game's record often says nothing on a copy. A ped copy within
    /// reach of our ped on foot, fists or a melee weapon in hand, that loses health was hit by us;
    /// with a gun in hand, or a car, or farther off, it was not.
    #[test]
    fn a_punch_on_a_copy_in_reach_is_ours() {
        const UNARMED: u32 = 0x5595_784F;
        let mut g = StubGame::new(1, [0.0; 3]);
        let rep = g.make(EntityKind::Ped, 2, [1.5, 0.0, 0.0], 0.0);
        let mut me = Blame::default();
        me.note(0, &Me { ped: g.player.unwrap(), weapon: UNARMED, ..Me::default() });
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        t.update(&mut g, &cfg, rep, false, &me, 200, false, 0);
        g.hurt(rep, 25, [0, 0]);
        t.update(&mut g, &cfg, rep, false, &me, 200, false, 50);
        assert_eq!(t.update(&mut g, &cfg, rep, false, &me, 200, false, 50 + HIT_SUM_MS).damage, Some(25));
        assert!(!Blame::default().within_reach([0.0; 3]), "no ped");
        let mut far = me.clone();
        far.note(10, &Me { ped: me.ped, pos: [-5.0, 0.0, 0.0], weapon: UNARMED, ..Me::default() });
        assert!(!far.within_reach([1.5, 0.0, 0.0]));
        let mut gun = me.clone();
        gun.note(10, &Me { ped: me.ped, weapon: PISTOL, ..Me::default() });
        assert!(!gun.within_reach([1.5, 0.0, 0.0]));
    }
}
