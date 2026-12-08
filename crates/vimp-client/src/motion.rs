//! How remote players and replica vehicles are moved, kept apart from the game so it can be
//! tested: gaits from speed, the on-foot goal, jump detection on the sender, and the
//! velocity-with-correction steering of vehicles someone else drives.
//!
//! Every behaviour here can be turned off in vimp.ini (see [`MotionConfig`]); `place` mode and
//! `vehicle_smoothing = 0` are vimp's original set-the-position-every-frame behaviour.

use vimp_proto::{EntityState, PlayerState};

use crate::interp::lerp_angle;

/// How remote players on foot are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteMotion {
    /// Tasked toward their position, so the game's locomotion animates them (default).
    Tasks,
    /// Position, heading and velocity set every frame (vimp's original behaviour: gliding).
    Place,
}

impl RemoteMotion {
    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("place") { Self::Place } else { Self::Tasks }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionConfig {
    pub remote_motion: RemoteMotion,
    /// Tasks mode: a remote ped is re-tasked this often (ms).
    pub task_interval_ms: u64,
    /// Tasks mode: snap (teleport) a remote ped this far from where it should be (m).
    pub ped_snap: f32,
    /// Tasks mode: the goal is this many seconds ahead along the velocity.
    pub lookahead_s: f32,
    /// Below this horizontal speed (m/s) a remote ped stands.
    pub stop_speed: f32,
    /// Walk below this speed, run up to `run_max`, sprint above (m/s).
    pub walk_max: f32,
    pub run_max: f32,
    /// Jumps: detected on the sender and replayed with TASK_JUMP on receivers.
    pub jumps: bool,
    /// Upward speed (m/s, on foot) that counts as a jump on the sender.
    pub jump_vz: f32,
    /// Vehicles driven by someone else: velocity + correction (true, `vehicle_motion = steer`) or
    /// placed every frame along the buffer (false, the default).
    pub vehicle_smoothing: bool,
    /// Correction gain (1/s) toward the interpolated position, and its cap (m/s).
    pub vehicle_gain: f32,
    pub vehicle_max_correction: f32,
    /// Snap a replica vehicle this far from where it should be (m).
    pub vehicle_snap: f32,
    /// Fraction of the rotation error closed each frame (0..1).
    pub vehicle_turn: f32,
    /// Also follow the sender's pitch and roll (false: yaw only, physics tilts it).
    pub vehicle_tilt: bool,
    /// Turn a replica's wheels to the steering its turn rate implies.
    pub vehicle_steer: bool,
    /// Interpolation delay grows to the sender's real update spacing (see interp::Buffer).
    pub adaptive_delay: bool,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            remote_motion: RemoteMotion::Tasks,
            task_interval_ms: 150,
            ped_snap: 3.0,
            lookahead_s: 0.6,
            stop_speed: 0.4,
            walk_max: 2.5,
            run_max: 6.0,
            jumps: true,
            jump_vz: 2.5,
            vehicle_smoothing: false,
            vehicle_gain: 2.0,
            vehicle_max_correction: 6.0,
            vehicle_snap: 4.0,
            vehicle_turn: 0.25,
            vehicle_tilt: true,
            vehicle_steer: true,
            adaptive_delay: true,
        }
    }
}

/// GTA's move blend ratios, as the title's scripts pass them (TASK_GO_STRAIGHT_TO_COORD's
/// block +0x10: 1.0, 2.0, 3.0).
pub const WALK: f32 = 1.0;
pub const RUN: f32 = 2.0;
pub const SPRINT: f32 = 3.0;

pub fn horizontal_speed(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

pub fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The move blend for a sender's state: walk, run or sprint; None when (nearly) stopped.
pub fn gait(cfg: &MotionConfig, s: &PlayerState) -> Option<f32> {
    let v = horizontal_speed(s.vel);
    if v < cfg.stop_speed {
        None
    } else if s.has(vimp_proto::flags::SPRINTING) || v > cfg.run_max {
        Some(SPRINT)
    } else if v > cfg.walk_max {
        Some(RUN)
    } else {
        Some(WALK)
    }
}

/// Where to send a moving remote ped: a little ahead of its shown position along its velocity
/// (horizontal; the ground decides the height).
pub fn ped_goal(cfg: &MotionConfig, s: &PlayerState) -> [f32; 3] {
    [s.pos[0] + s.vel[0] * cfg.lookahead_s, s.pos[1] + s.vel[1] * cfg.lookahead_s, s.pos[2]]
}

/// Sender side: a jump from the local player's motion (IS_PED_JUMPING never reads true on this
/// build). The flag is held for `HOLD_MS` so a lost packet does not lose the jump.
#[derive(Debug, Clone, Copy, Default)]
pub struct JumpDetector {
    until_ms: u64,
    last_start_ms: Option<u64>,
}

impl JumpDetector {
    pub const HOLD_MS: u64 = 300;
    /// No new jump this soon after one started (the rise of the same jump).
    pub const REARM_MS: u64 = 700;

    /// True while the JUMPING flag should be sent.
    pub fn update(&mut self, cfg: &MotionConfig, vel: [f32; 3], in_vehicle: bool, now_ms: u64) -> bool {
        if !cfg.jumps {
            return false;
        }
        let rearmed = self.last_start_ms.is_none_or(|t| now_ms.saturating_sub(t) >= Self::REARM_MS);
        if !in_vehicle && vel[2] > cfg.jump_vz && rearmed {
            self.last_start_ms = Some(now_ms);
            self.until_ms = now_ms + Self::HOLD_MS;
        }
        now_ms < self.until_ms
    }
}

/// The velocity to give a replica vehicle: the sender's, plus a proportional correction toward
/// where it should be, capped.
pub fn vehicle_velocity(cfg: &MotionConfig, target: &EntityState, current: [f32; 3]) -> [f32; 3] {
    let mut c = [
        (target.pos[0] - current[0]) * cfg.vehicle_gain,
        (target.pos[1] - current[1]) * cfg.vehicle_gain,
        // Height: half as firm, so the suspension and the road keep the say.
        (target.pos[2] - current[2]) * cfg.vehicle_gain * 0.5,
    ];
    let len = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    if len > cfg.vehicle_max_correction && len > 0.0 {
        let k = cfg.vehicle_max_correction / len;
        c = [c[0] * k, c[1] * k, c[2] * k];
    }
    [target.vel[0] + c[0], target.vel[1] + c[1], target.vel[2] + c[2]]
}

/// The rotation to set this frame: part of the way from `current` to the target's.
pub fn vehicle_rotation(cfg: &MotionConfig, target: &EntityState, current: Option<[f32; 3]>) -> [f32; 3] {
    let want = if cfg.vehicle_tilt { target.rot } else { [current.map_or(0.0, |c| c[0]), current.map_or(0.0, |c| c[1]), target.rot[2]] };
    match current {
        Some(c) => {
            let k = cfg.vehicle_turn.clamp(0.0, 1.0);
            [lerp_angle(c[0], want[0], k), lerp_angle(c[1], want[1], k), lerp_angle(c[2], want[2], k)]
        }
        None => want,
    }
}

/// [`vehicle_rotation`] for a frame of `dt` seconds: `vehicle_turn` is the fraction closed per
/// 1/60 s, so a 15 fps game turns its replicas as fast as a 60 fps one.
pub fn vehicle_rotation_dt(cfg: &MotionConfig, target: &EntityState, current: Option<[f32; 3]>, dt: f32) -> [f32; 3] {
    let turn = cfg.vehicle_turn.clamp(0.0, 1.0);
    let k = 1.0 - (1.0 - turn).powf((dt * 60.0).max(0.0));
    vehicle_rotation(&MotionConfig { vehicle_turn: k, ..*cfg }, target, current)
}

/// The steering (-1 right .. 1 left) a car turning at the target's yaw rate at its speed has:
/// a bicycle model with a 2.7 m wheelbase and 0.6 rad full lock; reversing steers the other way.
pub fn steer_bias(t: &EntityState) -> f32 {
    let speed = horizontal_speed(t.vel);
    if speed < 1.0 {
        return 0.0;
    }
    let yaw = t.rot[2];
    let forward = [-yaw.sin(), yaw.cos()];
    let dir = if t.vel[0] * forward[0] + t.vel[1] * forward[1] < 0.0 { -1.0 } else { 1.0 };
    let angle = (t.ang_vel[2] * 2.7 / speed).atan() * dir;
    (angle / 0.6).clamp(-1.0, 1.0)
}

/// Upside down or on its side (roll or pitch past ~70 degrees) while the sender's is not.
pub fn overturned(target: &EntityState, current: Option<[f32; 3]>) -> bool {
    let tipped = |r: [f32; 3]| r[0].abs() > 1.2 || r[1].abs() > 1.2;
    current.is_some_and(|c| tipped(c) && !tipped(target.rot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vimp_proto::flags;

    fn ps(vel: [f32; 3]) -> PlayerState {
        PlayerState { pos: [10.0, 20.0, 30.0], vel, ..Default::default() }
    }

    #[test]
    fn gaits_from_speed() {
        let c = MotionConfig::default();
        assert_eq!(gait(&c, &ps([0.1, 0.1, 0.0])), None, "standing");
        assert_eq!(gait(&c, &ps([0.0, 0.0, -5.0])), None, "falling straight down is not walking");
        assert_eq!(gait(&c, &ps([1.5, 0.0, 0.0])), Some(WALK));
        assert_eq!(gait(&c, &ps([0.0, 4.0, 0.0])), Some(RUN));
        assert_eq!(gait(&c, &ps([5.0, 5.0, 0.0])), Some(SPRINT));
        let mut s = ps([3.0, 0.0, 0.0]);
        s.flags |= flags::SPRINTING;
        assert_eq!(gait(&c, &s), Some(SPRINT), "the sender's sprint flag wins");
        assert_eq!(RemoteMotion::parse(" Place "), RemoteMotion::Place);
        assert_eq!(RemoteMotion::parse("tasks"), RemoteMotion::Tasks);
        assert_eq!(RemoteMotion::parse(""), RemoteMotion::Tasks);
    }

    #[test]
    fn goal_leads_along_velocity_at_the_same_height() {
        let c = MotionConfig { lookahead_s: 0.5, ..Default::default() };
        let g = ped_goal(&c, &ps([4.0, -2.0, 3.0]));
        assert_eq!(g, [12.0, 19.0, 30.0]);
    }

    #[test]
    fn jumps_are_detected_once_and_held() {
        let c = MotionConfig::default();
        let mut j = JumpDetector::default();
        assert!(!j.update(&c, [3.0, 0.0, 0.5], false, 1000), "running");
        assert!(!j.update(&c, [0.0, 0.0, 4.0], true, 1010), "not in a vehicle");
        assert!(j.update(&c, [0.0, 0.0, 4.5], false, 1020), "the take-off");
        assert!(j.update(&c, [0.0, 0.0, 0.0], false, 1300), "held");
        assert!(!j.update(&c, [0.0, 0.0, -3.0], false, 1330), "over");
        // Still rising 400 ms in: the same jump, not a new one.
        let mut j = JumpDetector::default();
        assert!(j.update(&c, [0.0, 0.0, 5.0], false, 0));
        assert!(!j.update(&c, [0.0, 0.0, 3.0], false, 400));
        assert!(j.update(&c, [0.0, 0.0, 5.0], false, 800), "a second jump");
        let off = MotionConfig { jumps: false, ..Default::default() };
        assert!(!JumpDetector::default().update(&off, [0.0, 0.0, 9.0], false, 0));
    }

    #[test]
    fn vehicle_velocity_corrects_proportionally_and_caps() {
        let c = MotionConfig { vehicle_gain: 2.0, vehicle_max_correction: 6.0, ..Default::default() };
        let t = EntityState { pos: [100.0, 0.0, 10.0], vel: [20.0, 0.0, 0.0], ..Default::default() };
        assert_eq!(vehicle_velocity(&c, &t, [100.0, 0.0, 10.0]), [20.0, 0.0, 0.0], "on track: the sender's velocity");
        let v = vehicle_velocity(&c, &t, [99.0, 0.0, 10.0]);
        assert!((v[0] - 22.0).abs() < 1e-4, "1 m behind: +2 m/s {v:?}");
        let v = vehicle_velocity(&c, &t, [100.0, 0.0, 11.0]);
        assert!((v[2] + 1.0).abs() < 1e-4, "1 m high: down at half gain {v:?}");
        let v = vehicle_velocity(&c, &t, [90.0, 0.0, 10.0]);
        assert!((v[0] - 26.0).abs() < 1e-3, "capped at 6 m/s: {v:?}");
    }

    #[test]
    fn rotation_easing_does_not_depend_on_the_frame_rate() {
        let c = MotionConfig { vehicle_turn: 0.25, vehicle_tilt: false, ..Default::default() };
        let t = EntityState { rot: [0.0, 0.0, 1.0], ..Default::default() };
        // One second at 60 fps and at 15 fps end in the same place.
        let mut a = [0.0f32; 3];
        for _ in 0..60 {
            a = vehicle_rotation_dt(&c, &t, Some(a), 1.0 / 60.0);
        }
        let mut b = [0.0f32; 3];
        for _ in 0..15 {
            b = vehicle_rotation_dt(&c, &t, Some(b), 1.0 / 15.0);
        }
        assert!((a[2] - b[2]).abs() < 1e-3, "{a:?} {b:?}");
        let one = vehicle_rotation_dt(&c, &t, Some([0.0; 3]), 1.0 / 60.0);
        assert!((one[2] - 0.25).abs() < 1e-4, "a 60 fps frame closes vehicle_turn: {one:?}");
    }

    #[test]
    fn steering_from_the_turn_rate() {
        // 10 m/s north (yaw 0), turning left at 0.5 rad/s.
        let t = EntityState { vel: [0.0, 10.0, 0.0], ang_vel: [0.0, 0.0, 0.5], ..Default::default() };
        let s = steer_bias(&t);
        assert!(s > 0.1 && s < 1.0, "left: {s}");
        let back = EntityState { vel: [0.0, -5.0, 0.0], ..t };
        assert!(steer_bias(&back) < 0.0, "reversing: the other way");
        assert_eq!(steer_bias(&EntityState { ang_vel: [0.0, 0.0, 1.0], ..Default::default() }), 0.0, "standing");
    }

    #[test]
    fn vehicle_rotation_turns_part_way_the_short_way() {
        use std::f32::consts::PI;
        let c = MotionConfig { vehicle_turn: 0.5, ..Default::default() };
        let t = EntityState { rot: [0.2, 0.0, PI - 0.1], ..Default::default() };
        let r = vehicle_rotation(&c, &t, Some([0.0, 0.0, -PI + 0.1]));
        assert!((r[0] - 0.1).abs() < 1e-5, "{r:?}");
        assert!((r[2].abs() - PI).abs() < 1e-4, "across the wrap, not round the long way: {r:?}");
        assert_eq!(vehicle_rotation(&c, &t, None), t.rot, "nothing to start from: the target");
        let yaw_only = MotionConfig { vehicle_tilt: false, vehicle_turn: 1.0, ..Default::default() };
        let r = vehicle_rotation(&yaw_only, &t, Some([0.05, -0.03, 0.0]));
        assert!((r[0] - 0.05).abs() < 1e-6 && (r[1] + 0.03).abs() < 1e-6, "pitch/roll kept: {r:?}");
        assert!(overturned(&t, Some([3.0, 0.0, 0.0])));
        assert!(!overturned(&t, Some([0.1, 0.1, 0.0])));
        assert!(!overturned(&t, None));
    }
}
