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

use crate::game::{Game, GameRef, valid};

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

/// What became of a replica this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Outcome {
    /// Damage we did to it, to send to its owner.
    pub damage: Option<u16>,
    /// Remake it (dead here, alive at its owner's).
    pub respawn: bool,
}

/// A replica's health as we last left it, and its owner's.
#[derive(Debug, Clone, Copy, Default)]
pub struct HealthTrack {
    /// Its health here after our last look.
    expected: Option<i32>,
    /// The owner's health last applied here.
    applied: Option<i32>,
    dead_since: Option<u64>,
}

impl HealthTrack {
    /// One frame for replica `e`: damage we did (our ped `me`, or the vehicle we are in), the
    /// owner's health (`owner_health`, 0 unknown) and death (`owner_dead`) applied.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, g: &mut dyn Game, cfg: &CombatConfig, e: GameRef, me: GameRef, my_vehicle: Option<GameRef>, owner_health: i32, owner_dead: bool, now_ms: u64) -> Outcome {
        let mut out = Outcome::default();
        let here = g.health(e);
        if let (Some(h), Some(exp)) = (here, self.expected)
            && h < exp
        {
            let by_me = (valid(me) && g.damaged_by(e, me)) || my_vehicle.is_some_and(|v| valid(v) && g.damaged_by(e, v));
            if by_me && cfg.friendly_fire {
                out.damage = Some((exp - h).clamp(1, i32::from(u16::MAX)) as u16);
            }
            g.clear_damage(e);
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

    #[test]
    fn damage_is_reported_and_health_follows_the_owner() {
        let mut g = StubGame::new(1, [0.0; 3]);
        let me = g.player.unwrap();
        let rep = g.make(EntityKind::Ped, 2, [5.0, 0.0, 0.0], 0.0);
        let cfg = CombatConfig::default();
        let mut t = HealthTrack::default();
        assert_eq!(t.update(&mut g, &cfg, rep, me, None, 200, false, 0), Outcome::default());
        // We shoot it: 40 damage, reported.
        g.hurt(rep, 40, me);
        assert_eq!(t.update(&mut g, &cfg, rep, me, None, 200, false, 10).damage, Some(40));
        // Someone else hurts it: not ours to report.
        let other = g.make(EntityKind::Ped, 3, [9.0, 0.0, 0.0], 0.0);
        g.hurt(rep, 10, other);
        assert_eq!(t.update(&mut g, &cfg, rep, me, None, 200, false, 20).damage, None);
        // The owner says 160: applied here.
        t.update(&mut g, &cfg, rep, me, None, 160, false, 30);
        assert_eq!(g.entities[&rep].health, 160);
        // Friendly fire off: nothing sent.
        let off = CombatConfig { friendly_fire: false, ..cfg };
        g.hurt(rep, 5, me);
        assert_eq!(t.update(&mut g, &off, rep, me, None, 160, false, 40).damage, None);
        // The owner dies: killed here. Alive again later but dead here: remade after a while.
        t.update(&mut g, &cfg, rep, me, None, 0, true, 50);
        assert!(g.entities[&rep].health <= 0);
        assert!(!t.update(&mut g, &cfg, rep, me, None, 200, false, 60).respawn);
        assert!(t.update(&mut g, &cfg, rep, me, None, 200, false, 60 + cfg.respawn_ms).respawn);
    }
}
