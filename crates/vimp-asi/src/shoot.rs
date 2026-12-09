//! Copies aiming and firing with the game's own weapon task, and their bullets leaving the
//! weapon's muzzle. Addresses and evidence: docs/gadget-use.md.
//!
//! TASK_SHOOT_WITH_WEAPON(ped, &params) takes a 0x68-byte parameter block: mode at +0x00 (0 aim
//! and hold, 1 fire), the target entity at +0x04 (none here), the target point at +0x30 (packed
//! x y, then z), the duration in ms at +0x40 (-1: until told otherwise; the task is not made
//! unless it is -1 or above 0), the firing pattern at +0x44, flags at +0x48..+0x4E and +0x58,
//! 1.0 at +0x50 and 1 at +0x5C. The game makes it for any ped (no player check).

use std::time::Duration;

use vimp_script::natives::pack_xy;

/// TASK_SHOOT_WITH_WEAPON: (ped 2, params pointer).
pub const TASK_SHOOT_WITH_WEAPON: u64 = 0xD675_188D_F755_6A17;
/// GET_ENTITY_BONE_INDEX_BY_NAME: (entity 2, bone name hash) -> index (-1 none).
pub const BONE_INDEX_BY_NAME: u64 = 0x3893_EDB1_4535_7016;
/// GET_WORLD_POSITION_OF_ENTITY_BONE: (entity 2, index) -> position (packed x y, z).
pub const BONE_POSITION: u64 = 0xCB97_E35A_7D30_5AF1;
/// SHOOT_SINGLE_BULLET_BETWEEN_COORDS_IGNORE_ENTITY: from (xy, z), to (xy, z), damage, 1, weapon,
/// owner ped (2), 1, -1.0, 0, the entity to pass through (2), and an entity (2, none here).
pub const BULLET_IGNORING: u64 = 0xF485_D074_1C58_8BD1;
/// joaat("gun_muzzle"): the muzzle bone of a weapon model.
pub const GUN_MUZZLE: u32 = 0x614C_6A44;
/// The single-shot firing pattern (joaat("FIRING_PATTERN_SINGLE_SHOT")).
pub const SINGLE_SHOT: u32 = 0x5D60_E4E0;

pub const MODE_AIM: u32 = 0;
pub const MODE_FIRE: u32 = 1;
/// A fire task lasts this long (one shot at the single-shot pattern); the aim is given again after.
pub const FIRE_MS: i32 = 300;
pub const FIRE_HOLD: Duration = Duration::from_millis(400);

/// An aiming copy is given its aim task again when the aim turns this much (radians, ~3 degrees)...
pub const RETASK_TURN: f32 = 0.05;
/// ...or after this long, and never sooner than [`RETASK_MIN`] after the last.
pub const RETASK_EVERY: Duration = Duration::from_secs(3);
pub const RETASK_MIN: Duration = Duration::from_millis(300);

/// The parameter block (14 cells of 8 bytes; the game reads the first 0x68 bytes).
pub fn params(mode: u32, at: [f32; 3], duration_ms: i32, pattern: u32) -> [u64; 14] {
    let mut b = [0u8; 0x70];
    let put32 = |b: &mut [u8; 0x70], off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    put32(&mut b, 0x00, mode);
    b[0x30..0x38].copy_from_slice(&pack_xy(at[0], at[1]).to_le_bytes());
    put32(&mut b, 0x38, at[2].to_bits());
    put32(&mut b, 0x40, duration_ms as u32);
    put32(&mut b, 0x44, pattern);
    if mode == MODE_FIRE {
        // As the game's own fire tasks at a point: +0x4C and +0x4D set.
        b[0x4C] = 1;
        b[0x4D] = 1;
    }
    put32(&mut b, 0x50, 1.0f32.to_bits());
    put32(&mut b, 0x5C, 1);
    let mut cells = [0u64; 14];
    for (i, c) in cells.iter_mut().enumerate() {
        *c = u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
    }
    cells
}

/// Whether an aiming copy's task is given again: its aim turned by [`RETASK_TURN`] seen from
/// `from` (the copy), or [`RETASK_EVERY`] passed; never within [`RETASK_MIN`].
pub fn retask_due(was: [f32; 3], at: [f32; 3], from: [f32; 3], since: Duration) -> bool {
    if since < RETASK_MIN {
        return false;
    }
    if since >= RETASK_EVERY {
        return true;
    }
    let d = |p: [f32; 3]| [p[0] - from[0], p[1] - from[1], p[2] - from[2]];
    let (a, b) = (d(was), d(at));
    let la = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let lb = (b[0] * b[0] + b[1] * b[1] + b[2] * b[2]).sqrt();
    if la < 0.01 || lb < 0.01 {
        return true;
    }
    let cos = ((a[0] * b[0] + a[1] * b[1] + a[2] * b[2]) / (la * lb)).clamp(-1.0, 1.0);
    cos.acos() > RETASK_TURN
}

/// Where a bullet starts when the muzzle bone is not found: `back` m from the weapon object's
/// origin toward the target.
pub fn ahead_of(origin: [f32; 3], to: [f32; 3], back: f32) -> [f32; 3] {
    let d = [to[0] - origin[0], to[1] - origin[1], to[2] - origin[2]];
    let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if l < 0.01 {
        return origin;
    }
    [origin[0] + d[0] / l * back, origin[1] + d[1] / l * back, origin[2] + d[2] / l * back]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(c: &[u64; 14], off: usize) -> u32 {
        let mut b = Vec::new();
        for x in c {
            b.extend_from_slice(&x.to_le_bytes());
        }
        u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
    }

    #[test]
    fn aim_block_layout() {
        let c = params(MODE_AIM, [1.5, -2.0, 3.25], -1, 0);
        assert_eq!(u32_at(&c, 0x00), 0, "aim");
        assert_eq!(c[6], pack_xy(1.5, -2.0), "+0x30: packed x y");
        assert_eq!(f32::from_bits(u32_at(&c, 0x38)), 3.25, "+0x38: z");
        assert_eq!(u32_at(&c, 0x40) as i32, -1, "held");
        assert_eq!(u32_at(&c, 0x44), 0, "no pattern");
        assert_eq!(f32::from_bits(u32_at(&c, 0x50)), 1.0);
        assert_eq!(u32_at(&c, 0x5C), 1);
        assert_eq!(c[9] & 0xFFFF_0000_0000, 0, "+0x4C/+0x4D clear when aiming");
        assert_eq!(c[11] & 0xFF, 0, "+0x58 clear");
    }

    #[test]
    fn fire_block_sets_the_pattern_and_flags() {
        let c = params(MODE_FIRE, [0.0, 0.0, 0.0], FIRE_MS, SINGLE_SHOT);
        assert_eq!(u32_at(&c, 0x00), 1);
        assert_eq!(u32_at(&c, 0x40), 300);
        assert_eq!(u32_at(&c, 0x44), 0x5D60_E4E0);
        assert_eq!(u32_at(&c, 0x4C) & 0xFFFF, 0x0101, "+0x4C and +0x4D");
    }

    #[test]
    fn muzzle_bone_name() {
        assert_eq!(vimp_proto::model::joaat("gun_muzzle"), GUN_MUZZLE);
        assert_eq!(vimp_proto::model::joaat("FIRING_PATTERN_SINGLE_SHOT"), SINGLE_SHOT);
    }

    #[test]
    fn retask_on_a_turn_or_a_while_but_not_at_once() {
        let from = [0.0, 0.0, 0.0];
        let at = [60.0, 0.0, 0.0];
        assert!(!retask_due(at, [60.0, 2.0, 0.0], from, Duration::from_millis(100)), "too soon");
        assert!(!retask_due(at, [60.0, 2.0, 0.0], from, Duration::from_millis(500)), "2 m at 60 m: under 3 degrees");
        assert!(retask_due(at, [60.0, 4.0, 0.0], from, Duration::from_millis(500)), "4 m at 60 m: over");
        assert!(retask_due(at, at, from, RETASK_EVERY), "renewed now and then");
    }

    #[test]
    fn a_bullet_starts_ahead_of_the_weapon() {
        let p = ahead_of([0.0, 0.0, 1.0], [10.0, 0.0, 1.0], 0.3);
        assert!((p[0] - 0.3).abs() < 1e-5 && p[1] == 0.0 && p[2] == 1.0);
        assert_eq!(ahead_of([1.0, 1.0, 1.0], [1.0, 1.0, 1.0], 0.3), [1.0, 1.0, 1.0]);
    }
}
